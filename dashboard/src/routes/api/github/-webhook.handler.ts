import crypto from "node:crypto";
import { Data, Effect, Option, Redacted, Result as EffectResult, Schema } from "effect";
import {
  decodeGithubCheckSuitePayload,
  decodeGithubInstallationPayload,
  decodeGithubInstallationRepositoriesPayload,
  decodeGithubPullRequestPayload,
  decodeGithubPushPayload,
} from "#/modules/github/github-webhook-contracts";
import { GITHUB_BUILD_WORKFLOW_PATH } from "#/modules/github/github-build-workflow";
import {
  createGithubBuildRunCompletedEvent,
  githubRunEndedId,
  createGithubCheckSuiteReceivedEvent,
  createGithubPullRequestReceivedEvent,
  createGithubPushReceivedEvent,
  githubInstallationReceived,
  githubInstallationRepositoriesReceived,
} from "#/modules/github/github.events";
import { sendInngestEvent } from "#/modules/inngest/client";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import { readCappedBody } from "#/server/capped-body";
import { AppConfig } from "#/server/config.server";

/** GitHub caps webhook payloads at 25 MB, so anything larger is not GitHub and is refused before it is buffered. */
const MAX_PAYLOAD_BYTES = 25 * 1024 * 1024;

const workflowRunPayloadSchema = Schema.Struct({
  action: Schema.String,
  workflow_run: Schema.Struct({ id: Schema.Number, run_attempt: Schema.Number, path: Schema.String }),
});
const checkSuiteAppSchema = Schema.Struct({
  check_suite: Schema.Struct({ app: Schema.Struct({ id: Schema.Number }) }),
});

class GithubWebhookReadError extends Data.TaggedError(
  "GithubWebhookReadError",
)<{ readonly cause: unknown }> {}

/** A push, check suite or pull request GitHub sent that Ployz can't read: GitHub keeps it as failed, so it shows there. */
function rejectDelivery(input: { deliveryId: string; eventKind: string; rejection: "malformed" | "unsupported_action" }) {
  return Effect.logWarning("Rejected webhook delivery.", input).pipe(Effect.as(new Response("Rejected webhook", { status: 422 })));
}

const verifyWebhookSignature = Effect.fn("Github.verifyWebhookSignature")(function* (body: string, signature: string | null) {
  const config = yield* AppConfig;
  if (!signature) return false;
  const expected = crypto
    .createHmac("sha256", Redacted.value(config.github.appWebhookSecret))
    .update(body)
    .digest("hex");
  const expectedBuffer = Buffer.from(`sha256=${expected}`);
  const actualBuffer = Buffer.from(signature);
  if (expectedBuffer.length !== actualBuffer.length) return false;
  return crypto.timingSafeEqual(expectedBuffer, actualBuffer);
});

export const handleGithubWebhookRequest = Effect.fn(
  "Github.handleWebhookRequest",
)(function* (request: Request) {
  const bytes = yield* Effect.tryPromise({
    try: () => readCappedBody(request, MAX_PAYLOAD_BYTES),
    catch: (cause) => new GithubWebhookReadError({ cause }),
  });
  if (bytes === null) return new Response("Payload too large", { status: 413 });
  const body = new TextDecoder().decode(bytes);
  const signature = request.headers.get("x-hub-signature-256");
  const event = request.headers.get("x-github-event");
  const deliveryId = request.headers.get("x-github-delivery");

  const valid = yield* verifyWebhookSignature(body, signature);
  if (!valid) {
    yield* Effect.logWarning("Webhook signature invalid.", { deliveryId, event });
    return new Response("Invalid signature", { status: 401 });
  }
  if (!deliveryId) {
    yield* Effect.logWarning("Webhook has no delivery id.", { event });
    return new Response("Missing delivery id", { status: 400 });
  }

  const payload = Schema.decodeUnknownOption(
    Schema.fromJsonString(Schema.Unknown),
  )(body);
  if (Option.isNone(payload)) {
    return event === "push" || event === "check_suite" || event === "pull_request"
      ? yield* rejectDelivery({ deliveryId, eventKind: event, rejection: "malformed" })
      : new Response("Malformed webhook", { status: 400 });
  }
  if (event === "ping") return new Response("OK", { status: 200 });
  // A completed build workflow run settles its waiting Image Build unless its report already did;
  // every other run is ignored.
  if (event === "workflow_run") {
    const run = Schema.decodeUnknownOption(workflowRunPayloadSchema)(payload.value);
    if (Option.isSome(run) && run.value.action === "completed" && run.value.workflow_run.path === GITHUB_BUILD_WORKFLOW_PATH) {
      const { id: runId, run_attempt: runAttempt } = run.value.workflow_run;
      yield* enqueueEvent(createGithubBuildRunCompletedEvent({ id: githubRunEndedId(runId, runAttempt), runId }));
    }
    return new Response("OK", { status: 200 });
  }

  if (event === "push") {
    const decoded = decodeGithubPushPayload(payload.value);
    if (EffectResult.isFailure(decoded)) {
      return yield* rejectDelivery({
        deliveryId,
        eventKind: "push",
        rejection: "malformed",
      });
    }
    yield* sendInngestEvent(
      createGithubPushReceivedEvent({
        deliveryId,
        ...decoded.success,
      }),
    );
    return new Response("OK", { status: 200 });
  }

  if (event === "check_suite") {
    // Ployz's own check suite never counts as CI, so its deliveries stop here.
    const app = Schema.decodeUnknownOption(checkSuiteAppSchema)(payload.value);
    const { appId } = (yield* AppConfig).github;
    if (Option.isSome(app) && String(app.value.check_suite.app.id) === appId) {
      return new Response("OK", { status: 200 });
    }
    const decoded = decodeGithubCheckSuitePayload(payload.value);
    if (EffectResult.isFailure(decoded)) {
      return yield* rejectDelivery({
        deliveryId,
        eventKind: "check_suite",
        rejection:
          decoded.failure.code === "unsupported_action"
            ? "unsupported_action"
            : "malformed",
      });
    }
    yield* sendInngestEvent(
      createGithubCheckSuiteReceivedEvent({
        deliveryId,
        ...decoded.success,
      }),
    );
    return new Response("OK", { status: 200 });
  }

  if (event === "pull_request") {
    const decoded = decodeGithubPullRequestPayload(payload.value);
    if (EffectResult.isFailure(decoded)) {
      return yield* rejectDelivery({
        deliveryId,
        eventKind: "pull_request",
        rejection: "malformed",
      });
    }
    if (decoded.success) {
      yield* sendInngestEvent(
        createGithubPullRequestReceivedEvent({
          deliveryId,
          ...decoded.success,
        }),
      );
    }
    return new Response("OK", { status: 200 });
  }

  if (event === "installation") {
    const decoded = decodeGithubInstallationPayload(payload.value);
    if (EffectResult.isFailure(decoded)) {
      return yield* rejectDelivery({
        deliveryId,
        eventKind: "installation",
        rejection: "malformed",
      });
    }
    yield* sendInngestEvent(
      githubInstallationReceived.create({
        deliveryId,
        ...decoded.success,
      }),
    );
    return new Response("OK", { status: 200 });
  }

  if (event === "installation_repositories") {
    const decoded = decodeGithubInstallationRepositoriesPayload(payload.value);
    if (EffectResult.isFailure(decoded)) {
      return yield* rejectDelivery({
        deliveryId,
        eventKind: "installation_repositories",
        rejection: "malformed",
      });
    }
    yield* sendInngestEvent(
      githubInstallationRepositoriesReceived.create({
        deliveryId,
        ...decoded.success,
      }),
    );
    return new Response("OK", { status: 200 });
  }

  yield* Effect.logWarning("Webhook event unsupported.", { deliveryId, event });
  return new Response("Unsupported webhook event", { status: 422 });
});
