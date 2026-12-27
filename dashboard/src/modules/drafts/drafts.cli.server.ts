import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { decodeBody, type CliCall, type CliRoutes } from "#/modules/commands/cli-call.server";
import {
  alreadyAdded, authorOf, dropProposal, emptyPatch, offeredByCli, listDrafts, listProposals, parseNamespace, parsePatch, type Proposal, propose,
  readStaging, saveStaging, type Staging, takeProposal,
} from "#/modules/drafts/drafts.server";
import { importArchivedDrafts } from "#/modules/drafts/archive-import.server";
import { engineSources } from "#/modules/drafts/staged-source";
import { Uuid } from "#/lib/schema";
import { callerEnvironment, throughAgent } from "#/modules/identity/actor";
import { requireAccessById } from "#/modules/organization/access.server";
import type { Permission } from "#/modules/organization/permissions";
import { landsIn } from "#/modules/policy/decide";
import { decodeSearch } from "#/server/api-route";
import { cliRefusalResponse, Validation } from "#/server/public-error";

const stagingWire = (staging: Staging) => ({
  namespace: staging.namespace,
  patch: staging.patch,
  sources: engineSources(staging.sources),
  revision: staging.revision,
  updated_at: staging.updatedAt,
  author: staging.author,
});

const proposalWire = (proposal: Proposal) => ({
  id: proposal.id,
  namespace: proposal.namespace,
  title: proposal.title,
  author: proposal.author,
  patch: proposal.patch,
  skipped: proposal.skipped,
  created_at: proposal.createdAt,
});

const Revision = Schema.Int.check(Schema.isGreaterThanOrEqualTo(0));
const Save = Schema.Struct({ patch: Schema.Unknown, revision: Revision });
const Discard = Schema.Struct({ revision: Schema.NumberFromString.pipe(Schema.decodeTo(Revision)) });
const Offer = Schema.Struct({ patch: Schema.Unknown, title: Schema.optional(Schema.String.check(Schema.isMaxLength(200))) });

/** The Environment `call` names, once the caller may use `permission` there. */
const environmentOf = (call: CliCall, permission: Permission) => Effect.gen(function* () {
  const namespace = yield* parseNamespace(call.id ?? "");
  yield* requireAccessById(call.caller, call.caller.organization.id, permission, landsIn(namespace));
  return namespace;
});

const AGENT_STAGES = "An agent proposes changes for a person to stage. Send it to drafts/<environment>/proposals. Nothing was staged.";

const stagedBy = (call: CliCall, permission: Permission) => Effect.gen(function* () {
  if (throughAgent(call.caller)) return yield* new Validation({ message: AGENT_STAGES, userFacing: true });
  return yield* environmentOf(call, permission);
});

const NO_PROPOSAL = cliRefusalResponse({ code: "not_found", message: "No such proposal. Someone may have taken or dropped it.", details: null });
const isProposalId = Schema.is(Uuid);

/** What a save that read an older revision answers: 409, nothing written, and the staging that stands. */
const stale = (current: Staging) => cliRefusalResponse({
  code: "conflict",
  message: "Someone saved this Environment's draft since you read it. Nothing was saved; edit the one below and save again.",
  details: stagingWire(current),
});

/**
 * `/api/cli/drafts/*`: an Environment's staging, which `ployz` shares with the dashboard when signed in to Cloud, and
 * the proposals agents and links leave for a person. Cloud keeps unsigned Patches only; a person signs on their device.
 */
export const draftsCliRoutes = {
  "GET drafts": ({ caller }) => Effect.gen(function* () {
    yield* requireAccessById(caller, caller.organization.id, "project:read");
    const { staged, proposals } = yield* listDrafts(caller.organization.id);
    // A token held to one Environment hears of that Environment's drafts only.
    const held = callerEnvironment(caller);
    const readable = ({ namespace }: { readonly namespace: string }) => held === undefined || namespace === held;
    return { staged: staged.filter(readable).map(stagingWire), proposals: proposals.filter(readable).map(proposalWire) };
  }),
  "GET drafts/:id": (call) => Effect.gen(function* () {
    const namespace = yield* environmentOf(call, "project:read");
    const organizationId = call.caller.organization.id;
    return {
      ...stagingWire(yield* readStaging(organizationId, namespace)),
      proposals: (yield* listProposals(organizationId, namespace)).map(proposalWire),
    };
  }),
  "POST drafts/:id": (call) => Effect.gen(function* () {
    const namespace = yield* stagedBy(call, "changes:stage");
    const input = yield* decodeBody(Save, call.request, "Send the draft as patch, and the revision you read as revision. Nothing was saved.");
    const patch = yield* parsePatch(JSON.stringify(input.patch) ?? "", namespace);
    const saved = yield* saveStaging(call.caller.organization.id, namespace, patch, input.revision, authorOf(call.caller));
    return saved.saved ? stagingWire(saved.staging) : stale(saved.current);
  }),
  "DELETE drafts/:id": (call) => Effect.gen(function* () {
    const namespace = yield* stagedBy(call, "changes:stage");
    const { revision } = yield* decodeSearch(Discard, call.request, new Validation({ message: "Send the revision you read as ?revision=. Nothing was discarded.", userFacing: true }));
    const saved = yield* saveStaging(call.caller.organization.id, namespace, emptyPatch(namespace), revision, authorOf(call.caller));
    return saved.saved ? stagingWire(saved.staging) : stale(saved.current);
  }),
  "POST drafts/:id/proposals": (call) => Effect.gen(function* () {
    const namespace = yield* environmentOf(call, "changes:stage");
    const input = yield* decodeBody(Offer, call.request, "Send the proposal as patch, and a short title if you like. Nothing was proposed.");
    const patch = yield* offeredByCli(yield* parsePatch(JSON.stringify(input.patch) ?? "", namespace));
    const staged = alreadyAdded(patch, (yield* readStaging(call.caller.organization.id, namespace)).patch);
    if (staged !== null) return yield* new Validation({ message: `${staged} is already staged as a new Service, waiting for a person to deploy it. Nothing was proposed.`, userFacing: true });
    const { proposal } = yield* propose(call.caller.organization.id, { patch, title: input.title ?? null, author: authorOf(call.caller) });
    return proposalWire(proposal);
  }),
  "POST drafts/:id/import": (call) => Effect.gen(function* () {
    const namespace = yield* stagedBy(call, "changes:stage");
    const imported = yield* importArchivedDrafts(call.caller.organization.id, namespace);
    return imported.kind === "imported"
      ? { imported: true, made: imported.made, proposal: proposalWire(imported.proposal) }
      : cliRefusalResponse({ code: imported.kind === "none" ? "not_found" : "unavailable", message: imported.message, details: null });
  }),
  "POST proposals/:id/take": (call) => Effect.gen(function* () {
    if (throughAgent(call.caller)) return yield* new Validation({ message: AGENT_STAGES, userFacing: true });
    yield* requireAccessById(call.caller, call.caller.organization.id, "changes:stage");
    if (!isProposalId(call.id)) return NO_PROPOSAL;
    return stagingWire(yield* takeProposal(call.caller.organization.id, call.id, authorOf(call.caller)));
  }),
  "DELETE proposals/:id": (call) => Effect.gen(function* () {
    if (throughAgent(call.caller)) return yield* new Validation({ message: "An agent can't drop a proposal; a person decides. Nothing was dropped.", userFacing: true });
    yield* requireAccessById(call.caller, call.caller.organization.id, "changes:stage");
    if (!isProposalId(call.id)) return NO_PROPOSAL;
    return yield* dropProposal(call.caller.organization.id, call.id);
  }),
} satisfies CliRoutes;
