import "@tanstack/react-start/server-only";
import type { ConfigTrusted } from "@ployz/sdk";
import { AGENT_HEADER } from "@ployz/sdk/cloud-contract";
import { Effect, Option, Schema } from "effect";
import { approvalAsks, writeDecided } from "#/modules/config-store/store-asks";
import { hasApprover, needsPerson } from "#/modules/operations/gate.server";
import { askDestructive, askOnVolumeLoss, type DeployLinked, linkDeploy } from "#/modules/deploy-approval/deploy-link.server";
import { stagingAgent } from "#/modules/deploy-asks/staging-agent";
import { callStore } from "#/modules/config-store/config-store.server";
import { asRecord } from "#/lib/json";
import { refusal } from "#/lib/refusal";
import { cliRefusalResponse } from "#/server/public-error";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { StoreCommand, StoreQuery, StoreSealingTargets, type StoreCall } from "#/modules/config-store/store.contract";
import { receiveUpload } from "#/modules/config-store/upload.server";
import { proposeStoreWrite } from "#/modules/proposals/proposal-link.server";
import { callerEnvironment, callerPermissions } from "#/modules/identity/actor";
import { resolveCaller } from "#/modules/identity/caller.server";
import { decide, denied, kindOf } from "#/modules/policy/decide";
import { changeDecision } from "#/modules/policy/asks.server";
import { readClusterSealingToSeal } from "#/modules/sealing/cluster-sealing.server";
import { readCappedBody } from "#/server/capped-body";
import { NotFound, Validation } from "#/server/public-error";

/** Room for one whole Config file (256 KiB), however JSON escapes it. */
const MAX_REQUEST_BYTES = 4 * 1024 * 1024;

/**
 * `POST /api/config/read` and `/api/config/write`: the Config Store's two public operations, as the calling
 * Organization. `POST /api/config/sealing` tells a CLI whether its Organization seals secrets on the client, and
 * where a write's secrets land once it does. `POST /api/config/upload/<Deployment ID>` keeps a gzipped tar of the
 * source a Deployment the CLI admits next builds from. Nothing else of the Store is reachable over HTTPS.
 */
export const handleConfigRequest = Effect.fn("ConfigStore.handle")(function* (request: Request) {
  const operation = new URL(request.url).pathname.replace(/^\/api\/config\//, "");
  const upload = /^upload\/([^/]+)$/.exec(operation)?.[1];
  if (request.method !== "POST" || (operation !== "read" && operation !== "write" && operation !== "sealing" && upload === undefined)) {
    return yield* new NotFound({ message: "Not found." });
  }
  yield* Effect.annotateCurrentSpan("ployz.agent", request.headers.get(AGENT_HEADER) ?? "none");
  const caller = yield* resolveCaller(request.headers);
  if (upload !== undefined) {
    // A blob lands in no Environment: unreferenced, it's released after a day, and the Deployment that names it meets the Store's Environment check.
    const lacking = denied(decide(caller, "changes:deploy", { lands: "store" }));
    if (lacking !== null) return cliRefusalResponse({ code: "forbidden", message: lacking, details: { permission: "changes:deploy" } });
    const refused = yield* receiveUpload(yield* cloudStore, caller.organization.id, decodeURIComponent(upload), request.body);
    return refused === undefined
      ? Response.json({ uploaded: decodeURIComponent(upload) }, { headers: { "cache-control": "no-store" } })
      : cliRefusalResponse(refused);
  }
  const body = yield* Effect.tryPromise(() => readCappedBody(request, MAX_REQUEST_BYTES)).pipe(Effect.orElseSucceed(() => new Uint8Array(0)));
  if (body === null) {
    return cliRefusalResponse({ code: "invalid_argument", message: "The request is over 4 MiB.", details: { max_bytes: MAX_REQUEST_BYTES } });
  }
  const input: unknown = yield* Effect.try({
    try: () => JSON.parse(new TextDecoder().decode(body)),
    catch: () => new Validation({ message: "Expected a JSON body.", userFacing: true }),
  });
  const query = operation === "read" ? Option.getOrUndefined(Schema.decodeUnknownOption(StoreQuery)(input)) : undefined;
  const command = operation === "write" ? Option.getOrUndefined(Schema.decodeUnknownOption(StoreCommand)(input)) : undefined;
  const targets = operation === "sealing" ? Option.getOrUndefined(Schema.decodeUnknownOption(StoreSealingTargets)(input)) : undefined;
  const call: StoreCall | undefined = query !== undefined ? { operation: "read", query }
    : command !== undefined ? { operation: "write", command }
    : targets !== undefined ? { operation: "read", query: { query: "sealing_targets", ...targets } } : undefined;
  if (call === undefined) {
    const expected = operation === "read" ? "query" : operation === "sealing" ? "sealing target" : "command";
    return cliRefusalResponse({ code: "invalid_argument", message: `Expected a ${expected}.`, details: null });
  }
  // Without a server, the CLI hears so before the Store reads anything.
  const sealing = operation === "sealing" ? yield* readClusterSealingToSeal(caller.organization.id) : undefined;
  if (sealing !== undefined && sealing.state !== "ready") return Response.json(sealing, { headers: { "cache-control": "no-store" } });
  const byAgent = kindOf(caller) === "agent";
  const decision = call.operation === "write" ? yield* changeDecision(caller.organization.id, caller, call.command, { approver: yield* hasApprover(caller.organization.id) }) : null;
  if (call.operation === "write" && call.command.command === "admit" && call.command.admit === "deploy") {
    const link = yield* linkDeploy(caller, call.command);
    if (link !== null) {
      return cliRefusalResponse("refused" in link ? link.refused : linkedRefusal(link.linked));
    }
  }
  // Every write here is a CLI's: a plain-text secret from one that predates sealing is refused with the update to run.
  const gate = (approval: ConfigTrusted["approval"]) => ({
    approval, asks: approvalAsks(decision), permissions: callerPermissions(caller), environment: callerEnvironment(caller), from_cli: true,
    agent: stagingAgent(caller),
  } as const);
  const { result } = yield* writeDecided(decision, (approval) => callStore(caller.organization.id, caller.userId, call, gate(approval)));
  if (!result.ok && result.refusal.code === "approval_required" && byAgent && call.operation === "write") {
    const { command } = call;
    if (command.command === "admit" && command.admit === "deploy") {
      const asked = yield* askDestructive(caller, command);
      if (asked !== null) return cliRefusalResponse("refused" in asked ? asked.refused : linkedRefusal(asked.linked));
    }
    return cliRefusalResponse((yield* proposeStoreWrite(caller, command, result.refusal)) ?? needsPerson(command));
  }
  if (result.ok) {
    const answer = sealing === undefined ? result.value : { state: "ready", publicKey: sealing.publicKey, targets: result.value };
    return Response.json(answer, { headers: { "cache-control": "no-store" } });
  }
  if (byAgent && call.operation === "write" && call.command.command === "admit" && call.command.admit === "deploy") {
    const asked = yield* askOnVolumeLoss(caller, call.command, result.refusal);
    if (asked !== null) return cliRefusalResponse("refused" in asked ? asked.refused : linkedRefusal(asked.linked));
  }
  const yours = result.refusal.code === "confirmation_required";
  return cliRefusalResponse(yours ? { ...result.refusal, details: { ...asRecord(result.refusal.details), who: "you" } } : result.refusal);
});

const linkedRefusal = (linked: DeployLinked) =>
  refusal("conflict", linked.message, { proposal_id: linked.proposal_id, status: linked.status, url: linked.url });
