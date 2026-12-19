import "@tanstack/react-start/server-only";
import type { Patch } from "@ployz/sdk";
import { overlayPatch, patchFragment, stagePatch } from "@ployz/sdk/config";
import { Effect, Schema, SchemaIssue } from "effect";
import type { JsonObject } from "#/db/tables";
import { asRecord, projectJsonValue } from "#/lib/json";
import { NO_VISITOR_KEY } from "#/modules/agent/call-cloud.server";
import { isVisitorSession, openVisitorSession } from "#/modules/agent/visitor-key.server";
import { authorOf, emptyPatch, listProposals, parseNamespace, propose, readStaging } from "#/modules/drafts/drafts.server";
import { Changes, intentsOf, liveServices, resolveIntent } from "#/modules/drafts/live-edits";
import type { AgentCaller } from "#/modules/identity/actor";
import { requireAccessById } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { sdkFailureMessage } from "#/modules/runtime/ployz.server";
import { Forbidden, Validation } from "#/server/public-error";

/** A link longer than this won't survive a chat or an email; the proposal waits in the inbox instead. */
export const MAX_LINK_CHARS = 8000;

/** Where a person reviews an Organization's drafts, and the link that carries `patch` itself, when it's short enough. */
export const draftLinks = (appUrl: URL, organizationSlug: string, patch: Patch, proposal: string | null) => {
  const inbox = new URL(`/cloud/${organizationSlug}/~/drafts`, appUrl);
  if (proposal !== null) inbox.searchParams.set("proposal", proposal);
  const fragment = patchFragment(patch);
  const link = new URL(`/cloud/${organizationSlug}/~/apply`, appUrl);
  link.hash = fragment;
  return { review_at: inbox.href, link: link.href.length <= MAX_LINK_CHARS ? link.href : null };
};

type Outcome = { readonly ok: true; readonly value: JsonObject } | { readonly ok: false; readonly refusal: { readonly code: string; readonly message: string; readonly details?: JsonObject } };

const refuse = (code: string, message: string, details?: JsonObject): Outcome =>
  ({ ok: false, refusal: details === undefined ? { code, message } : { code, message, details } });

const NAMESPACE = { type: "string", description: "The Environment, by its Namespace as ployz names it, such as shop--production." } as const;

export type DraftTool = {
  readonly name: string;
  readonly title: string;
  readonly description: string;
  readonly inputSchema: JsonObject;
  readonly readOnly: boolean;
  readonly run: (caller: AgentCaller, input: JsonObject, appUrl: URL) => Effect.Effect<Outcome, never, Effect.Services<ReturnType<typeof runPropose>> | Effect.Services<ReturnType<typeof runShow>>>;
};

const ShowInput = Schema.Struct({ namespace: Schema.String });
const ProposeInput = Schema.Struct({ namespace: Schema.String, title: Schema.String.check(Schema.isMaxLength(200)), changes: Changes });

const issues = SchemaIssue.makeFormatterStandardSchemaV1();

/** `input` as `schema` reads it, or a Validation naming the first field that doesn't fit. */
const decodeInput = <S extends Schema.Decoder<unknown>>(schema: S, input: JsonObject) =>
  Schema.decodeUnknownEffect(schema)(input, { onExcessProperty: "error" }).pipe(
    Effect.mapError((error) => {
      const [first] = issues(error.issue).issues;
      const at = (first?.path ?? []).map(String).join(".");
      return new Validation({ message: `${at === "" ? "" : `${at}: `}${first?.message ?? "This input doesn't fit"}. Nothing changed.`, userFacing: true });
    }),
  );

const environment = (caller: AgentCaller, namespaceName: string, permission: "project:read" | "changes:stage") =>
  Effect.gen(function* () {
    const namespace = yield* parseNamespace(namespaceName);
    yield* requireAccessById(caller, caller.organization.id, permission, landsIn(namespace));
    return namespace;
  });

const runShow = Effect.fn("DraftTools.show")(function* (caller: AgentCaller, raw: JsonObject) {
  const input = yield* decodeInput(ShowInput, raw);
  const namespace = yield* environment(caller, input.namespace, "project:read");
  const staging = yield* readStaging(caller.organization.id, namespace);
  const proposals = yield* listProposals(caller.organization.id, namespace);
  return {
    ok: true,
    value: asRecord(projectJsonValue({
      namespace,
      staged: { patch: staging.patch, revision: staging.revision, updated_at: staging.updatedAt },
      proposals: proposals.map(({ id, title, author, patch, createdAt }) => ({ id, title, author: author.kind, patch, created_at: createdAt })),
    })) ?? {},
  } satisfies Outcome;
});

const runPropose = Effect.fn("DraftTools.propose")(function* (caller: AgentCaller, raw: JsonObject, appUrl: URL) {
  const input = yield* decodeInput(ProposeInput, raw);
  const namespace = yield* environment(caller, input.namespace, "changes:stage");
  const title = input.title.trim() === "" ? null : input.title.trim();
  const parsed = intentsOf(input.changes);
  if (!parsed.ok) return refuse("invalid_argument", `${parsed.why} Nothing was proposed.`);
  const opened = yield* openVisitorSession(caller.organization.id);
  if (!isVisitorSession(opened)) return refuse("unavailable", opened.reason === "no_key" ? NO_VISITOR_KEY : "This Organization has no servers yet.");
  const installed = yield* opened.installedSpecs(namespace).pipe(Effect.result);
  if (installed._tag === "Failure") return refuse("unavailable", `${sdkFailureMessage(installed.failure)} Nothing was proposed.`);
  const live = liveServices(installed.success.specs);
  const resolved = parsed.intents.map((intent) => resolveIntent(live, intent));
  const unresolved = resolved.flatMap((outcome, index) => outcome.ok ? [] : [`change ${index + 1}: ${outcome.why}`]);
  if (unresolved.length > 0) return refuse("invalid_argument", `${unresolved.join("; ")}. Nothing was proposed.`);
  const patch = resolved.reduce<Patch>((staged, outcome) => outcome.ok ? stagePatch(staged, outcome.action) : staged, emptyPatch(namespace));
  const { conflicts } = overlayPatch(patch, installed.success.specs, installed.success.complete);
  const { proposal } = yield* propose(caller.organization.id, { patch, title, author: authorOf(caller) });
  return {
    ok: true,
    value: asRecord(projectJsonValue({
      proposal: proposal.id,
      ...draftLinks(appUrl, caller.organization.slug, patch, proposal.id),
      conflicts,
      message: "Proposed. Nothing changed on your servers: a person reviews it, stages it and signs the deploy.",
    })) ?? {},
  } satisfies Outcome;
}, Effect.scoped);

/** A draft tool's answer when it fails: a refusal's own words, or nothing of an internal failure. */
const settle = <E, R>(effect: Effect.Effect<Outcome, E, R>) => effect.pipe(
  Effect.catchIf((error) => error instanceof Validation, (error) => Effect.succeed(refuse("invalid_argument", error.message))),
  Effect.catchIf((error) => error instanceof Forbidden, (error) => Effect.succeed(refuse("forbidden", error.message))),
  Effect.catch(() => Effect.succeed(refuse("unavailable", "Cloud couldn't answer this. Try again."))),
);

/**
 * The tools Remote MCP adds for drafts. An agent reads staging and proposes changes; it never stages, deploys or signs:
 * a proposal waits for a person, who takes it into staging and signs the deploy on their own device.
 */
export const DRAFT_TOOLS: ReadonlyArray<DraftTool> = [
  {
    name: "draft_show",
    title: "Show an Environment's drafts",
    description: "The changes staged for an Environment and the proposals waiting for a person, as Patches. Nothing here is deployed.",
    inputSchema: { type: "object", additionalProperties: false, properties: { namespace: NAMESPACE }, required: ["namespace"] },
    readOnly: true,
    run: (caller, input) => settle(runShow(caller, input)),
  },
  {
    name: "draft_propose",
    title: "Propose changes for a person to review",
    description: "Propose changes to an Environment's Services. Cloud reads what the Servers run, saves the changes as a proposal and answers a review link. Nothing deploys: a person stages it and signs. Variables take plain text only; ask a person to set secrets.",
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        namespace: NAMESPACE,
        title: { type: "string", description: "What the proposal does, in a few words." },
        changes: {
          type: "array",
          minItems: 1,
          items: {
            type: "object",
            additionalProperties: false,
            properties: {
              service: { type: "string", description: "The Service's name." },
              set: { type: "string", enum: ["image", "command", "var", "replicas", "remove", "secret"], description: "secret is always refused: ask a person to set secrets." },
              key: { type: "string", description: "For var: the variable's name." },
              to: { description: "image: an image reference. command: a list of strings. var: plain text, or null to unset. replicas: a whole number. remove: leave out." },
            },
            required: ["service", "set"],
          },
        },
      },
      required: ["namespace", "title", "changes"],
    },
    readOnly: false,
    run: (caller, input, appUrl) => settle(runPropose(caller, input, appUrl)),
  },
];
