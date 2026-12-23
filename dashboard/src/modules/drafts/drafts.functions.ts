import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { Uuid } from "#/lib/schema";
import {
  draftsInbox, dropDraftProposal, forgetOrganizationVisitorKey, importDrafts, makeOrganizationVisitorKey, saveLinkedPatch,
  stageDraftEdit, stageGithubService, takeDraftProposal, visitorKeyState,
} from "#/modules/drafts/drafts.dashboard.server";
import { githubIdSchema } from "#/modules/github/github-ingestion.contracts";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";

const Namespace = Schema.String.check(Schema.isMaxLength(200));
const ProposalInput = Schema.Struct({ ...OrganizationSlugInput.fields, id: Uuid });
const EnvironmentInput = Schema.Struct({ ...OrganizationSlugInput.fields, namespace: Namespace });
/** Each action and the Patch arrive as JSON text for the strict parser every client uses, which refuses what it doesn't know. */
const JsonText = Schema.String.check(Schema.isMaxLength(300_000));
const EditInput = Schema.Struct({ ...EnvironmentInput.fields, actions: JsonText });
const GithubServiceInput = Schema.Struct({
  ...EnvironmentInput.fields,
  name: Schema.NonEmptyString.check(Schema.isMaxLength(63)),
  repositoryId: githubIdSchema,
  installationId: githubIdSchema,
  branch: Schema.NonEmptyString.check(Schema.isMaxLength(256)),
  folder: Schema.String.check(Schema.isMaxLength(1024)),
});
const LinkedInput = Schema.Struct({ ...EnvironmentInput.fields, patch: JsonText });

export const draftsInboxServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, draftsInbox(context.actor, data)));

export const stageDraftEditServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(EditInput))
  .handler(({ context, data }) => runActor(context, stageDraftEdit(context.actor, data)));

export const stageGithubServiceServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(GithubServiceInput))
  .handler(({ context, data }) => runActor(context, stageGithubService(context.actor, data)));

export const saveLinkedPatchServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(LinkedInput))
  .handler(({ context, data }) => runActor(context, saveLinkedPatch(context.actor, data)));

export const takeDraftProposalServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(ProposalInput))
  .handler(({ context, data }) => runActor(context, takeDraftProposal(context.actor, data)));

export const dropDraftProposalServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(ProposalInput))
  .handler(({ context, data }) => runActor(context, dropDraftProposal(context.actor, data)));

export const importDraftsServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(EnvironmentInput))
  .handler(({ context, data }) => runActor(context, importDrafts(context.actor, data)));

export const visitorKeyServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, visitorKeyState(context.actor, data)));

export const makeVisitorKeyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, makeOrganizationVisitorKey(context.actor, data)));

export const forgetVisitorKeyServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, forgetOrganizationVisitorKey(context.actor, data)));
