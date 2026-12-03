import "@tanstack/react-start/server-only";
import type { ConfigCommand, ConfigTrusted } from "@ployz/sdk";
import { Effect, Option, Schema } from "effect";
import { approvalAsks } from "#/modules/config-store/store-asks";
import { approvalOf, gateOperation, hasApprover, needsPerson } from "#/modules/operations/gate.server";
import { linkDeploy } from "#/modules/deploy-approval/deploy-link.server";
import { callStore } from "#/modules/config-store/config-store.server";
import { asRecord } from "#/lib/json";
import { refusal } from "#/lib/refusal";
import { cliRefusalResponse } from "#/server/public-error";
import { protector, protectorOnly, unprotectAsked } from "#/modules/config-store/protected.server";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { isProtectedAsk, StoreCommand, StoreQuery, StoreSealingTargets, type StoreCall } from "#/modules/config-store/store.contract";
import { receiveUpload } from "#/modules/config-store/upload.server";
import { proposeStoreWrite, proposeUnprotect } from "#/modules/proposals/proposal-link.server";
import { callerEnvironment, callerPermissions } from "#/modules/identity/actor";
import { resolveCaller } from "#/modules/identity/caller.server";
import { decide, denied, kindOf, OWNER_OR_ADMIN, storeChange } from "#/modules/policy/decide";
import { changeDecision, ruleRefusal } from "#/modules/policy/rules.server";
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
  // The CLI names a detected coding agent; the span is all that reads it.
  const agent = request.headers.get("x-ployz-agent");
  yield* Effect.annotateCurrentSpan("ployz.agent", agent ?? "none");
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
  const byAgent = caller.via === "agent";
  const decision = call.operation === "write" ? yield* changeDecision(caller.organization.id, caller, call.command, { approver: yield* hasApprover(caller.organization.id) }) : null;
  const ruled = ruleRefusal(decision);
  if (ruled !== null) return cliRefusalResponse(ruled);
  // A Deploy this caller can't sign, or a member's into a Protected Environment, waits at a link. A CLI that predates links reads the link in the refusal.
  if (call.operation === "write" && call.command.command === "admit" && call.command.admit === "deploy") {
    const link = yield* linkDeploy(caller, call.command);
    if (link !== null) {
      return cliRefusalResponse("refused" in link ? link.refused : refusal("conflict", link.linked.message, { proposal_id: link.linked.proposal_id, status: link.linked.status, url: link.linked.url }));
    }
  }
  // An Organization rule's ask never turns into a yes because Ployz couldn't hold the Deploy for a person.
  if (call.operation === "write" && call.command.command === "admit" && (call.command.admit === "deploy" || call.command.admit === "latest")
    && !byAgent && decision?.effect === "ask" && decision.rule.source === "organization") {
    return cliRefusalResponse(refusal("conflict", "An Organization rule asks a person before this deploy, and Ployz couldn't hold it for one. Nothing deployed.", { rule: decision.rule }));
  }
  const change = call.operation === "write" ? storeChange(call.command) : null;
  // A yes to deleting Volume data is a person's own: a token's carried one is refused before the Store weighs it.
  if (call.operation === "write" && change !== null && carriesConsent(call.command)) {
    const refused = denied(decide(caller, change, { destroys: true }));
    if (refused !== null) return cliRefusalResponse(refusal("forbidden", refused));
  }
  // Unprotecting an Environment from `ployz` or `ployz mcp` waits for a person's yes.
  const unprotect = call.operation === "write"
    ? yield* unprotectAsked(caller.organization.id, call.command).pipe(
      Effect.catchTag("StoreRefused", (error) => Effect.succeed({ refused: error.refusal })),
    )
    : null;
  if (unprotect !== null && "refused" in unprotect) return cliRefusalResponse(unprotect.refused);
  if (unprotect?.asked) {
    const refused = protectorOnly(caller, unprotect.place.environmentId);
    if (refused !== null) return cliRefusalResponse(refused);
    const gated = yield* gateOperation(caller, approvalOf(request), unprotect.asked, { environment: unprotect.place.environmentId });
    if (!gated.ok && gated.asksPerson !== undefined) return cliRefusalResponse(yield* proposeUnprotect(caller, unprotect.asked, unprotect.command, unprotect.place));
    if (!gated.ok) return cliRefusalResponse(gated.refusal);
  }
  // Only an agent's write asks a person; the Store still asks an owner or admin for a member's in a Protected Environment.
  const asked = byAgent && decision?.effect === "ask";
  const approval: ConfigTrusted["approval"] = asked ? "required" : "not_required";
  // Every write here is a CLI's: a plain-text secret from one that predates sealing is refused with the update to run.
  const gate = (approval: ConfigTrusted["approval"]) => ({
    approval, asks: call.operation === "write" ? approvalAsks(caller.via, call.command) : "destroys", permissions: callerPermissions(caller),
    protector: protector(caller), environment: callerEnvironment(caller), from_cli: true,
  } as const);
  const sent: StoreCall = unprotect === null ? call : { operation: "write", command: unprotect.command };
  const result = yield* callStore(caller.organization.id, caller.userId, sent, gate(approval));
  if (!result.ok && result.refusal.code === "approval_required") {
    // An agent's write that needs a person waits in a proposal holding it, which the refusal links.
    if (byAgent && call.operation === "write") return cliRefusalResponse((yield* proposeStoreWrite(caller, call.command, result.refusal)) ?? needsPerson(call.command, result.refusal));
    if (isProtectedAsk(result.refusal)) return cliRefusalResponse(refusal("forbidden", OWNER_OR_ADMIN, { protected: true }));
  }
  if (result.ok) {
    const answer = sealing === undefined ? result.value : { state: "ready", publicKey: sealing.publicKey, targets: result.value };
    return Response.json(answer, { headers: { "cache-control": "no-store" } });
  }
  // The Store's ask to delete Volume data is answered at a person's own `ployz`, as Cloud's own asks are.
  const yours = result.refusal.code === "confirmation_required" && caller.via === "cli" && kindOf(caller) === "full";
  return cliRefusalResponse(yours ? { ...result.refusal, details: { ...asRecord(result.refusal.details), who: "you" } } : result.refusal);
});

/** Whether a write carries someone's yes to deleting Volume data: the Volumes it accepts losing, or every copy of. */
const carriesConsent = (command: ConfigCommand) =>
  Object.entries(command).some(([key, given]) => {
    if (key !== "accept_volume_loss" && key !== "every_copy") return false;
    if (Array.isArray(given)) return given.length > 0;
    return Object.values(asRecord(given) ?? {}).some((names) => Array.isArray(names) && names.length > 0);
  });

