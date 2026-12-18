import { Schema } from "effect";
import { githubIdSchema } from "#/modules/github/github-ingestion.contracts";
import {
  githubInstallationRepositoriesWebhookEventDataSchema,
  githubInstallationWebhookEventDataSchema,
} from "#/modules/github/github-webhook-contracts";
import { defineEvent } from "#/modules/inngest/define-event";

/** Each delivery is keyed by GitHub's delivery id, so a redelivery starts nothing new. */
export const githubInstallationReceived = defineEvent({
  name: "github/installation.received",
  schema: githubInstallationWebhookEventDataSchema,
  id: ({ deliveryId }) => deliveryId,
});

export const githubInstallationRepositoriesReceived = defineEvent({
  name: "github/installation-repositories.received",
  schema: githubInstallationRepositoriesWebhookEventDataSchema,
  id: ({ deliveryId }) => deliveryId,
});

/** What asked for the sync: a webhook (named by its event and action), the connect flow, or the nightly schedule. */
const RepositoriesSyncReason = Schema.Literals([
  "installation.created",
  "installation.deleted",
  "installation.suspend",
  "installation.unsuspend",
  "installation.new_permissions_accepted",
  "installation_repositories.added",
  "installation_repositories.removed",
  "manual-refresh",
  "scheduled",
]);

export const githubRepositoriesSyncRequested = defineEvent({
  name: "github/repositories-sync.requested",
  schema: Schema.Struct({ installationId: githubIdSchema, reason: RepositoriesSyncReason }),
});

export type GithubInstallationWebhookEventData = typeof githubInstallationReceived.schema.Type;
export type GithubInstallationRepositoriesWebhookEventData = typeof githubInstallationRepositoriesReceived.schema.Type;
