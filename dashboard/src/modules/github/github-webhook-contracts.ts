import { Data, Result, Schema } from "effect";
import { githubIdSchema, githubNonEmptyStringSchema } from "#/modules/github/github-ingestion.contracts";

const githubInstallationPayloadSchema = Schema.Struct({
  action: Schema.Literals([
    "created",
    "deleted",
    "suspend",
    "unsuspend",
    "new_permissions_accepted",
  ]),
  installation: Schema.Struct({
    id: githubIdSchema,
    account: Schema.Struct({
      login: githubNonEmptyStringSchema,
      type: githubNonEmptyStringSchema,
      avatar_url: githubNonEmptyStringSchema,
    }),
  }),
  sender: Schema.Struct({
    id: githubIdSchema,
    login: githubNonEmptyStringSchema,
  }),
});
// GitHub sends no default branch, URL or timestamp here, so a cache entry comes from the sync instead.
const githubInstallationRepositorySchema = Schema.Struct({ id: githubIdSchema });
const githubInstallationRepositoriesPayloadSchema = Schema.Struct({
  action: Schema.Literals(["added", "removed"]),
  installation: Schema.Struct({ id: githubIdSchema }),
  repositories_added: Schema.Array(githubInstallationRepositorySchema),
  repositories_removed: Schema.Array(githubInstallationRepositorySchema),
  sender: Schema.Struct({
    id: githubIdSchema,
    login: githubNonEmptyStringSchema,
  }),
});

export const githubInstallationWebhookEventDataSchema = Schema.Struct({
  deliveryId: githubNonEmptyStringSchema,
  ...githubInstallationPayloadSchema.fields,
});

export const githubInstallationRepositoriesWebhookEventDataSchema =
  Schema.Struct({
    deliveryId: githubNonEmptyStringSchema,
    ...githubInstallationRepositoriesPayloadSchema.fields,
  });

export type GithubInstallationWebhook =
  typeof githubInstallationPayloadSchema.Type;
export type GithubInstallationRepositoriesWebhook =
  typeof githubInstallationRepositoriesPayloadSchema.Type;

export class GithubWebhookContractError extends Data.TaggedError(
  "GithubWebhookContractError",
)<{
  readonly code: "malformed_payload" | "unsupported_action";
  readonly message: string;
}> {}

export function decodeGithubInstallationPayload<Input>(
  payload: Input,
): Result.Result<GithubInstallationWebhook, GithubWebhookContractError> {
  const decoded =
    Schema.decodeUnknownResult(githubInstallationPayloadSchema)(payload);
  return Result.isSuccess(decoded)
    ? Result.succeed(decoded.success)
    : Result.fail(
        new GithubWebhookContractError({
          code: "malformed_payload",
          message: "Malformed GitHub installation payload.",
        }),
      );
}

export function decodeGithubInstallationRepositoriesPayload<Input>(
  payload: Input,
): Result.Result<
  GithubInstallationRepositoriesWebhook,
  GithubWebhookContractError
> {
  const decoded = Schema.decodeUnknownResult(
    githubInstallationRepositoriesPayloadSchema,
  )(payload);
  return Result.isSuccess(decoded)
    ? Result.succeed(decoded.success)
    : Result.fail(
        new GithubWebhookContractError({
          code: "malformed_payload",
          message: "Malformed GitHub installation repositories payload.",
        }),
      );
}
