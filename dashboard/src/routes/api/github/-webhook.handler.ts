import crypto from "node:crypto";
import { Data, Effect, Option, Redacted, Result as EffectResult, Schema } from "effect";
import { decodeGithubBranchPush, decodeGithubInstallationPayload, decodeGithubInstallationRepositoriesPayload } from "#/modules/github/github-webhook-contracts";
import { drivePush } from "#/modules/driver/drive.server";
import { githubInstallationReceived, githubInstallationRepositoriesReceived } from "#/modules/github/github.events";
import { sendInngestEvent } from "#/modules/inngest/client";
import { readCappedBody } from "#/server/capped-body";
import { AppConfig } from "#/server/config.server";

/** GitHub caps webhook payloads at 25 MB, so anything larger is not GitHub and is refused before it is buffered. */
const MAX_PAYLOAD_BYTES = 25 * 1024 * 1024;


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
  if (Option.isNone(payload)) return new Response("Malformed webhook", { status: 400 });
  if (event === "ping") return new Response("OK", { status: 200 });
  // Cloud acts on none of these; it answers 200 so GitHub records the delivery as received.
  if (event === "workflow_run" || event === "check_suite" || event === "pull_request") {
    return new Response("OK", { status: 200 });
  }

  // A push only asks each linked Organization's Servers what their rules deploy; it carries no authority of its own.
  if (event === "push") {
    const decoded = decodeGithubBranchPush(payload.value);
    if (EffectResult.isFailure(decoded)) {
      return yield* rejectDelivery({ deliveryId, eventKind: "push", rejection: "malformed" });
    }
    if (decoded.success !== null) {
      const { branch, push } = decoded.success;
      yield* drivePush({
        deliveryId,
        installationId: push.installation.id,
        repositoryId: push.repository.id,
        repository: push.repository.full_name,
        branch,
        commit: push.after,
      });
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
