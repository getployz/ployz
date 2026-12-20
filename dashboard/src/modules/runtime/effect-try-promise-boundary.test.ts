import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";

const SRC = join(process.cwd(), "src");

const TRY_PROMISE_ALLOWLIST = new Set([
  "modules/runtime/ployz.server.ts",
  "modules/observe-store/clickhouse.server.ts",
  "modules/billing/polar-provider.server.ts",
  "modules/mail/mailer.server.ts",
  "modules/analytics/posthog.server.ts",
  "modules/github/github-observation.api.ts",
  "modules/ingress/cloudflare.api.server.ts",
  "modules/ingress/cloudflare.tunnel-reach.server.ts",
  "modules/github/github-source.server.ts",
  "modules/github/github-oidc.server.ts",
  "modules/github/github-authority.server.ts",
  "modules/cluster-domain/hosted-dns.server.ts",
  "modules/live-cluster/registry-host.server.ts",
  "modules/cluster-domain/ingress-probe.server.ts",
  "modules/config-store/store-sdk.server.ts",
  "modules/template-catalog/template-catalog.server.ts",
  "modules/onboarding/image-port.server.ts",
  "modules/cluster-domain/sync.server.ts",
  "modules/server-upgrade/server-upgrade.server.ts",
  "modules/passkeys/passkeys.server.ts",
  "modules/identity/auth.server.ts",
  "server/api-route.ts",
  "modules/agent/agent-calls.server.ts",
  "server/database.server.ts",
  "server/schema-compatibility.ts",
  "modules/marketing/marketing-proxy.server.ts",
  "modules/inngest/client.ts",
  "worker/worker.server.ts",
  "modules/observe-ingest/otlp.server.ts",
  "modules/observe-ingest/crash-ledger.server.ts",
  "modules/inngest/outbox.server.ts",
  "modules/organization/organization-state.server.ts",
  "routes/api/agent/$organizationSlug/-chat.handler.ts",
  "routes/api/checkin/-handler.ts",
  "routes/api/cli/agent/-agent.handler.ts",
  "routes/api/cli/agent/-calls.handler.ts",
  "routes/api/cli/-handlers.ts",
  "routes/api/config/-config.handler.ts",
  "routes/api/enroll/-handlers.ts",
  "routes/api/github/-webhook.handler.ts",
  "routes/api/logs/-logs.handler.ts",
  "routes/api/machines/-handlers.ts",
]);

function walk(dir: string): string[] {
  const entries = readdirSync(dir);
  const files: string[] = [];
  for (const entry of entries) {
    const path = join(dir, entry);
    if (statSync(path).isDirectory()) {
      files.push(...walk(path));
      continue;
    }
    if (path.endsWith(".ts") || path.endsWith(".tsx")) files.push(path);
  }
  return files;
}

describe("Effect.tryPromise call-site boundary", () => {
  it("keeps tryPromise inside provider and HTTP boundaries", () => {
    const hits = walk(SRC).flatMap((path) => {
      const rel = relative(SRC, path).replaceAll("\\", "/");
      if (
        rel.endsWith(".test.ts") ||
        rel.endsWith(".test.tsx") ||
        rel.endsWith(".postgres.test.ts")
      ) {
        return [];
      }
      if (TRY_PROMISE_ALLOWLIST.has(rel)) return [];
      const source = readFileSync(path, "utf8");
      const lines = source.split("\n");
      return lines.flatMap((line, index) =>
        line.includes("Effect.tryPromise")
          ? [`${rel}:${index + 1}: ${line.trim()}`]
          : [],
      );
    });
    expect(hits).toEqual([]);
  });
});
