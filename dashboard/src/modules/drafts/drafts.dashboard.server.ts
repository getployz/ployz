import "@tanstack/react-start/server-only";
import type { Patch } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { forgetVisitorKey, makeVisitorKey, readVisitorKey } from "#/modules/agent/visitor-key.server";
import { importableDrafts, importArchivedDrafts } from "#/modules/drafts/archive-import.server";
import { draftLinks } from "#/modules/drafts/draft-tools.server";
import {
  dropProposal, editStaging, offered, listDrafts, parseNamespace, parsePatch, propose, type StageAction, takeProposal,
} from "#/modules/drafts/drafts.server";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { AppConfig } from "#/server/config.server";
import { Conflict, Validation } from "#/server/public-error";

type Org = { readonly organizationSlug: string };

const readEdits = Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.Array(Schema.Unknown)));

/** Opening a link refuses a new Service, so a proposal that adds one has no link to copy. */
const addsService = (patch: Patch) => (patch.new ?? []).length > 0;

export const draftsInbox = Effect.fn("Drafts.inbox")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:read");
  const { staged, proposals } = yield* listDrafts(organization.id);
  const { app } = yield* AppConfig;
  return {
    staged,
    importable: yield* importableDrafts(organization.id),
    proposals: proposals.map((proposal) => ({
      ...proposal,
      link: addsService(proposal.patch) ? null : draftLinks(app.url, organization.slug, proposal.patch, proposal.id).link,
    })),
  };
});

/** One edit of an Environment's staging from the dashboard, saved at once: the same staging `ployz` reads. */
export const stageDraftEdit = Effect.fn("Drafts.stageEdit")(function* (
  actor: Actor, input: Org & { readonly namespace: string; readonly actions: string },
) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:stage", landsIn(namespace));
  const actions = yield* readEdits(input.actions).pipe(Effect.mapError(() => new Validation({ message: "Send the edits as a JSON list.", userFacing: true })));
  // SAFETY: stagePatch parses each action in full and refuses one it can't read.
  return yield* editStaging(organization.id, namespace, actions as ReadonlyArray<StageAction>, { kind: "person", userId: actor.userId });
});

/** A link's Patch, saved as a proposal a person reviews in the inbox. Nothing from the link is staged by opening it. */
export const saveLinkedPatch = Effect.fn("Drafts.saveLinked")(function* (actor: Actor, input: Org & { readonly patch: string; readonly namespace: string }) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:stage", landsIn(namespace));
  const patch = yield* offered(yield* parsePatch(input.patch, namespace));
  const { proposal } = yield* propose(organization.id, { patch, title: "Opened from a link", author: { kind: "link", userId: actor.userId } });
  return { id: proposal.id };
});

export const takeDraftProposal = Effect.fn("Drafts.take")(function* (actor: Actor, input: Org & { readonly id: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:stage");
  return yield* takeProposal(organization.id, input.id, { kind: "person", userId: actor.userId });
});

export const dropDraftProposal = Effect.fn("Drafts.drop")(function* (actor: Actor, input: Org & { readonly id: string }) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:stage");
  return yield* dropProposal(organization.id, input.id);
});

export const importDrafts = Effect.fn("Drafts.import")(function* (actor: Actor, input: Org & { readonly namespace: string }) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:stage", landsIn(namespace));
  const imported = yield* importArchivedDrafts(organization.id, namespace);
  if (imported.kind !== "imported") return yield* new Conflict({ message: imported.message, userFacing: true });
  return { id: imported.proposal.id, made: imported.made, skipped: imported.proposal.skipped };
});

export const visitorKeyState = Effect.fn("Drafts.visitorKey")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "agents:manage");
  return yield* readVisitorKey(organization.id);
});

export const makeOrganizationVisitorKey = Effect.fn("Drafts.makeVisitorKey")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "agents:manage");
  return yield* makeVisitorKey(organization.id);
});

export const forgetOrganizationVisitorKey = Effect.fn("Drafts.forgetVisitorKey")(function* (actor: Actor, input: Org) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "agents:manage");
  yield* forgetVisitorKey(organization.id);
  return null;
});
