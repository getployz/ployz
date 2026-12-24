import "@tanstack/react-start/server-only";
import type { EnvValue, Patch, PatchEdit, PreDeployHook } from "@ployz/sdk";
import { overlayPatch, patchFragment } from "@ployz/sdk/config";
import { Effect, Schema } from "effect";
import type { JsonObject } from "#/db/tables";
import { asRecord, projectJsonValue } from "#/lib/json";
import { visitorRead } from "#/modules/agent/visitor-key.server";
import { jsonSchema } from "#/modules/commands/define";
import {
  alreadyAdded, authorOf, listProposals, offeredByAgent, parseNamespace, parsePatch, patchIsEmpty, propose, readStaging,
} from "#/modules/drafts/drafts.server";
import { Changes, proposedPatch, refusedChanges } from "#/modules/drafts/proposed-changes";
import type { AgentCaller } from "#/modules/identity/actor";
import { requireAccessById } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { decodeInput, NAMESPACE, type Outcome, refuse, remoteTool, settle, VISITOR_REFUSALS } from "#/modules/agent/remote-tool.server";

/** A link longer than this won't survive a chat or an email; the proposal waits in the inbox instead. */
const MAX_LINK_CHARS = 8000;

/** Where a person reviews an Organization's drafts, and the link that carries `patch` itself, when it's short enough. */
export const draftLinks = (appUrl: URL, organizationSlug: string, patch: Patch, proposal: string | null) => {
  const inbox = new URL(`/cloud/${organizationSlug}/~/drafts`, appUrl);
  if (proposal !== null) inbox.searchParams.set("proposal", proposal);
  const fragment = patchFragment(patch);
  const link = new URL(`/cloud/${organizationSlug}/~/apply`, appUrl);
  link.hash = fragment;
  return { review_at: inbox.href, link: link.href.length <= MAX_LINK_CHARS ? link.href : null };
};

/** Marks a value an agent is not shown. */
const HIDDEN = "(a value; read it with ployz)";

const hidden = (value: EnvValue | ReadonlyArray<number> | null) => value === null ? null : HIDDEN;
const hideValues = <T>(values: Record<string, T>) => Object.fromEntries(Object.keys(values).map((key) => [key, HIDDEN]));
const hideHook = (hook: PreDeployHook | null) => hook === null ? null : { ...hook, environment: hideValues(hook.environment) };

/** `edit` with the values of variables and the content of config files left out. */
const hideEdit = (edit: PatchEdit) => {
  if ("var" in edit) return { var: { key: edit.var.key, from: hidden(edit.var.from), to: hidden(edit.var.to) } };
  if ("config" in edit) return { config: { name: edit.config.name, from: hidden(edit.config.from), to: hidden(edit.config.to) } };
  return "pre_deploy" in edit ? { pre_deploy: { from: hideHook(edit.pre_deploy.from), to: hideHook(edit.pre_deploy.to) } } : edit;
};

/** `patch` as an agent reads it: which variables and config files change, never what they hold, as logs and service_ls keep them back. */
const withoutValues = (patch: Patch) => ({
  ...patch,
  services: Object.fromEntries(Object.entries(patch.services ?? {}).map(([id, change]) => [id, "remove" in change ? change : {
    edit: {
      ...change.edit,
      edits: change.edit.edits.map(hideEdit),
    },
  }])),
  new: (patch.new ?? []).map((spec) => ({
    ...spec,
    container: { ...spec.container, environment: hideValues(spec.container.environment) },
    configs: spec.configs.map(({ name }) => ({ name, content: HIDDEN })),
    pre_deploy: hideHook(spec.pre_deploy),
  })),
});

const ShowInput = Schema.Struct({ namespace: Schema.String });
const ProposeInput = Schema.Struct({
  namespace: Schema.String.annotate({ description: NAMESPACE.description }),
  title: Schema.String.check(Schema.isMaxLength(200)).annotate({ description: "What the proposal does, in a few words." }),
  changes: Changes,
});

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
      staged: { patch: withoutValues(staging.patch), revision: staging.revision, updated_at: staging.updatedAt },
      proposals: proposals.map(({ id, title, author, patch, createdAt }) => ({ id, title, author: author.kind, patch: withoutValues(patch), created_at: createdAt })),
    })) ?? {},
  } satisfies Outcome;
});

const runPropose = Effect.fn("DraftTools.propose")(function* (caller: AgentCaller, raw: JsonObject, appUrl: URL) {
  const input = yield* decodeInput(ProposeInput, raw);
  const namespace = yield* environment(caller, input.namespace, "changes:stage");
  const title = input.title.trim() === "" ? null : input.title.trim();
  const refused = refusedChanges(input.changes);
  if (refused !== null) return refuse("invalid_argument", `${refused} Nothing was proposed.`);
  const read = yield* visitorRead(caller.organization.id, (session) => session.installedSpecs(namespace));
  if ("refused" in read) return refuse("unavailable", `${VISITOR_REFUSALS[read.refused]} Nothing was proposed.`);
  const installed = read.answer;
  const proposed = proposedPatch(namespace, installed.specs, input.changes);
  if (!proposed.ok) return refuse("invalid_argument", `${proposed.why} Nothing was proposed.`);
  const patch = yield* offeredByAgent(yield* parsePatch(JSON.stringify(proposed.value), namespace));
  if (patchIsEmpty(patch)) return refuse("invalid_argument", "The servers already run all of this. Nothing was proposed.");
  const staged = alreadyAdded(patch, (yield* readStaging(caller.organization.id, namespace)).patch);
  if (staged !== null) return refuse("invalid_argument", `${staged} is already staged as a new Service, waiting for a person to deploy it. Nothing was proposed.`);
  const { conflicts } = overlayPatch(patch, installed.specs, installed.complete, [], installed.last_ran);
  const { proposal } = yield* propose(caller.organization.id, { patch, title, author: authorOf(caller) });
  return {
    ok: true,
    value: asRecord(projectJsonValue({
      proposal: proposal.id,
      // Not the link: its Patch carries each variable's live value, which an agent never reads.
      review_at: draftLinks(appUrl, caller.organization.slug, patch, proposal.id).review_at,
      conflicts,
      message: "Proposed. Nothing changed on your servers: a person reviews it, stages it and signs the deploy.",
    })) ?? {},
  } satisfies Outcome;
});

/**
 * The tools Remote MCP adds for drafts. An agent reads staging and proposes changes; it never stages, deploys or signs:
 * a proposal waits for a person, who takes it into staging and signs the deploy on their own device.
 */
export const DRAFT_TOOLS = [
  remoteTool({
    name: "draft_show",
    title: "Show an Environment's drafts",
    description: "The changes staged for an Environment and the proposals waiting for a person, as Patches. Nothing here is deployed.",
    inputSchema: { type: "object", additionalProperties: false, properties: { namespace: NAMESPACE }, required: ["namespace"] },
    readOnly: true,
    run: (caller, input) => settle(runShow(caller, input)),
  }),
  remoteTool({
    name: "draft_propose",
    title: "Propose changes for a person to review",
    description: "Propose changes to any setting of an Environment's Services, or a new Service. Cloud reads what the Servers run, saves the changes as a proposal and answers a review link. Nothing deploys: a person stages it and signs. Send plain values only: a person sets secrets and adds volumes.",
    inputSchema: jsonSchema(ProposeInput),
    readOnly: false,
    run: (caller, input, appUrl) => settle(runPropose(caller, input, appUrl)),
  }),
];
