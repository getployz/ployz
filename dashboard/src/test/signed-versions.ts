import type { ConfigQuery, EnvironmentRef, PlanView, PostedVersion } from "@ployz/sdk";
import { versionSteps } from "@ployz/sdk/authority";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { callStore } from "#/modules/config-store/config-store.server";
import { firstServer } from "#/modules/deploy-approval/deploy-tap";
import { CLUSTER } from "#/modules/deploy-approval/rule-view.test-fixture";
import { organizationMachine } from "#/modules/machines/tables";
import { Database } from "#/server/database.server";

/** The versions a passkey signs for `plan`, with a fresh Volume's first Server picked from `members` as the tap does. */
export function versionsFor(plan: PlanView, members: readonly string[] = []): PostedVersion[] {
  const names = new Set((plan.unsigned ?? []).filter(({ needs }) => needs === "version").map(({ service }) => service));
  const services = (plan.target ?? []).filter((spec) => names.has(spec.name));
  if (services.length === 0) return [];
  const tags = services.map((spec) => spec.container.image).filter((image) => !image.includes("@sha256:"));
  const draft = versionSteps({
    cluster: CLUSTER, namespace: plan.namespace, volumes: plan.volumes, services,
    first_on: firstServer(plan, services, members),
    pins: Object.fromEntries(tags.map((tag) => [tag, `${tag}@sha256:${"a".repeat(64)}`])),
    operation: "4".repeat(32), issued_at: Date.now(), expires_at: Date.now() + 600_000, seed: Array.from({ length: 16 }, () => 3),
    against: { trusted: { devices: [], passkeys: [], grants: [] }, containers: [] },
  });
  return (draft?.steps ?? []).map((step) => {
    const posted: PostedVersion = { statement: { body: step.body, signatures: [] }, births: step.births };
    if (step.tag !== undefined) posted.pin = { tag: step.tag, image: step.image };
    return posted;
  });
}

const members = Effect.fn(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ id: organizationMachine.machineId }).from(organizationMachine)
    .where(eq(organizationMachine.organizationId, organizationId));
  return rows.map(({ id }) => id).sort();
});

export const signedVersions = (
  organizationId: string, environment: EnvironmentRef, services: readonly string[] = [], plan: Partial<Extract<ConfigQuery, { query: "plan" }>> = {},
) => callStore(organizationId, null, { operation: "read", query: { query: "plan", environment, services: [...services], target: true, ...plan } }).pipe(
  Effect.flatMap((read) => read.ok ? members(organizationId).pipe(Effect.map((ids) => versionsFor(read.value, ids)))
    : Effect.die(new Error(read.refusal.message))),
);
