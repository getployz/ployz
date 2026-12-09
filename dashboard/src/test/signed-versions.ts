import type { ConfigQuery, EnvironmentRef, PlanView, PostedVersion } from "@ployz/sdk";
import { versionSteps } from "@ployz/sdk/authority";
import { Effect } from "effect";
import { readStore } from "#/modules/config-store/config-store.server";
import { CLUSTER } from "#/modules/deploy-approval/rule-view.test-fixture";

/** The versions of each Service `plan` ships that a Server runs only signed, as a passkey's tap posts them. */
export function versionsFor(plan: PlanView): PostedVersion[] {
  const names = new Set((plan.unsigned ?? []).filter(({ needs }) => needs === "version").map(({ service }) => service));
  const services = (plan.target ?? []).filter((spec) => names.has(spec.name));
  if (services.length === 0) return [];
  const tags = services.map((spec) => spec.container.image).filter((image) => !image.includes("@sha256:"));
  const draft = versionSteps({
    cluster: CLUSTER, namespace: plan.namespace, volumes: plan.volumes, services,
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

/** The versions a Deploy of `services` (every one when empty) of `environment` carries once a passkey signed it. */
export const signedVersions = (
  organizationId: string, environment: EnvironmentRef, services: readonly string[] = [], plan: Partial<Extract<ConfigQuery, { query: "plan" }>> = {},
) => readStore(organizationId, { query: "plan", environment, services: [...services], target: true, ...plan }).pipe(Effect.map(versionsFor));
