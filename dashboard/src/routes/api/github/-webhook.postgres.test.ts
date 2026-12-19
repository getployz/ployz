import { testConfigEnvironment } from "#/test/config-environment";
import { createHmac } from "node:crypto";
import { assert, it } from "@effect/vitest";
import { ConfigProvider, Effect, Layer } from "effect";
import { Inngest } from "inngest";
import type { JsonValue } from "#/db/schema";
import { InngestClient } from "#/modules/inngest/client";
import { AppConfig } from "#/server/config.server";
import { Database, DatabaseLive } from "#/server/database.server";
import { sql } from "drizzle-orm";
import { postgresTestDatabase } from "#/test/postgres";
import { handleGithubWebhookRequest } from "./-webhook.handler";

const webhookSecret = "github-webhook-secret";
const SHOP = "00000000-0000-4000-8000-000000000001";
const LAB = "00000000-0000-4000-8000-000000000002";

function request(event: string, deliveryId: string, payload: JsonValue) {
  const body = JSON.stringify(payload);
  const signature = createHmac("sha256", webhookSecret).update(body).digest("hex");
  return new Request("http://localhost/api/github/webhook", {
    method: "POST",
    headers: {
      "x-hub-signature-256": `sha256=${signature}`,
      "x-github-event": event,
      "x-github-delivery": deliveryId,
    },
    body,
  });
}

it.live(
  "authenticates, decodes, dispatches, and rejects malformed GitHub ingress",
  () =>
    Effect.gen(function* () {
      const testDatabase = yield* postgresTestDatabase;
      const sent: unknown[] = [];
      const inngest = new Inngest({ id: "github-webhook-contract" });
      inngest.send = async (input) => {
        sent.push(input);
        return { ids: ["event-1"] };
      };
      const config = AppConfig.layer.pipe(
        Layer.provide(
          ConfigProvider.layer(
            ConfigProvider.fromEnv({
              env: {
                ...testConfigEnvironment(),
                DATABASE_URL: testDatabase.url.href,
                GITHUB_APP_WEBHOOK_SECRET: webhookSecret,
              },
            }),
          ),
        ),
      );
      const layer = Layer.mergeAll(
        config,
        DatabaseLive.pipe(Layer.provide(config)),
        Layer.succeed(InngestClient, inngest),
      );

      yield* Effect.gen(function* () {
        const invalid = yield* handleGithubWebhookRequest(
          new Request("http://localhost/api/github/webhook", {
            method: "POST",
            headers: { "x-hub-signature-256": "sha256=invalid" },
            body: "{}",
          }),
        );
        assert.strictEqual(invalid.status, 401);
        assert.strictEqual(sent.length, 0);

        const accepted = yield* handleGithubWebhookRequest(
          request("installation", "delivery-installation", {
            action: "created",
            installation: {
              id: 99,
              account: {
                login: "acme",
                type: "Organization",
                avatar_url: "https://example.test/avatar.png",
              },
            },
            sender: { id: 123, login: "nick" },
            hook: { secret: "must-not-leave-boundary" },
          }),
        );
        assert.strictEqual(accepted.status, 200);
        assert.strictEqual(sent.length, 1);
        const serialized = JSON.stringify(sent[0]);
        assert.match(serialized, /delivery-installation/);
        assert.notMatch(serialized, /must-not-leave-boundary/);

        const workflowRun = yield* handleGithubWebhookRequest(
          request("workflow_run", "delivery-workflow-run", { action: "completed" }),
        );
        assert.strictEqual(workflowRun.status, 200);
        assert.strictEqual(sent.length, 1);

        const repositoriesAdded = yield* handleGithubWebhookRequest(
          request("installation_repositories", "delivery-repositories-added", {
            action: "added",
            installation: { id: 99 },
            repository_selection: "selected",
            repositories_added: [
              { id: 4243, node_id: "R_4243", name: "docs", full_name: "acme/docs", private: true },
            ],
            repositories_removed: [],
            requester: null,
            sender: { id: 123, login: "nick" },
          }),
        );
        assert.strictEqual(repositoriesAdded.status, 200);
        assert.strictEqual(sent.length, 2);
        assert.match(JSON.stringify(sent[1]), /delivery-repositories-added/);

        const { drizzle } = yield* Database;
        yield* drizzle.execute(sql`insert into organization(id,name,slug) values(${SHOP},'Shop','shop'),(${LAB},'Lab','lab')`);
        yield* drizzle.execute(sql`insert into github_installation(installation_id,account_login,account_type) values(17,'acme','Organization')`);
        yield* drizzle.execute(sql`insert into organization_github_installation(organization_id,installation_id,connected_github_login) values(${SHOP},17,'ada'),(${LAB},17,'ada')`);
        const branchPush = {
          ref: "refs/heads/main",
          after: "a".repeat(40),
          installation: { id: 17 },
          repository: { id: 42, full_name: "acme/web" },
        };
        // GitHub redelivers a push under its first delivery ID: each Organization's drive keeps its ID, so the
        // redelivery starts nothing new.
        for (const _ of [1, 2]) {
          const push = yield* handleGithubWebhookRequest(request("push", "delivery-push", branchPush));
          assert.strictEqual(push.status, 200);
        }
        // One send carries every Organization's drive.
        const drives = sent.slice(2).flatMap((batch) => (batch as { id: string }[]).map((event) => event.id));
        assert.deepStrictEqual(drives.sort(), [
          `drive:${SHOP}:push:delivery-push`, `drive:${SHOP}:push:delivery-push`,
          `drive:${LAB}:push:delivery-push`, `drive:${LAB}:push:delivery-push`,
        ]);
        for (const quiet of [
          { ...branchPush, ref: "refs/tags/v1" },
          { ...branchPush, deleted: true, after: "0".repeat(40) },
        ]) {
          assert.strictEqual((yield* handleGithubWebhookRequest(request("push", "delivery-quiet", quiet))).status, 200);
        }
        assert.strictEqual(sent.length, 4);
        assert.strictEqual(
          (yield* handleGithubWebhookRequest(request("push", "delivery-push-malformed", { installation: { id: 17 } }))).status,
          422,
        );
        sent.splice(2);

        const rejected = yield* handleGithubWebhookRequest(
          request("installation", "delivery-malformed", { action: "created", installation: { id: 17 } }),
        );
        assert.strictEqual(rejected.status, 422);
        assert.strictEqual(sent.length, 2);
      }).pipe(Effect.provide(layer));
    }),
  60_000,
);
