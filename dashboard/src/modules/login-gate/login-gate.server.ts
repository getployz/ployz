import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import type { ConfigQuery, ConfigView } from "@ployz/sdk";
import { callStoreAsMember } from "#/modules/config-store/config-store.server";
import type { Actor } from "#/modules/identity/actor";
import { listAccessibleOrganizations } from "#/modules/organization/access.server";
import { readClusterSealing } from "#/modules/sealing/cluster-sealing.server";

export type LoginDomain = {
  readonly organization: { readonly slug: string; readonly name: string };
  readonly project: string;
  readonly environment: string;
  readonly cluster: string | null;
};

const isView = <V extends ConfigView["view"]>(value: ConfigView, view: V): value is Extract<ConfigView, { view: V }> => value.view === view;

const viewOf = <V extends ConfigView["view"]>(answer: { ok: true; value: ConfigView } | { ok: false }, view: V) =>
  answer.ok && isView(answer.value, view) ? answer.value : null;

const ownerIn = Effect.fn("LoginGate.ownerIn")(function* (actor: Actor, slug: string, hostname: string) {
  const read = (query: ConfigQuery) => callStoreAsMember(actor, slug, { operation: "read", query });
  const projects = viewOf(yield* read({ query: "projects" }), "projects");
  if (projects === null) return null;
  for (const { name: project, environments } of projects.projects) {
    for (const environment of environments) {
      const domains = viewOf(yield* read({ query: "domains", environment: { project, environment }, service: null }), "domains");
      if (domains !== null && (domains.domains.some((domain) => domain.hostname === hostname) || domains.deployed?.includes(hostname))) {
        return { project, environment };
      }
    }
  }
  return null;
});

export const findLoginDomain = Effect.fn("LoginGate.find")(function* (actor: Actor, hostname: string) {
  const organizations = (yield* listAccessibleOrganizations(actor)).filter((organization) => organization.access === "member");
  for (const organization of organizations) {
    const place = yield* ownerIn(actor, organization.slug, hostname).pipe(Effect.catch(() => Effect.succeed(null)));
    if (place === null) continue;
    const sealing = yield* readClusterSealing(organization.id);
    return {
      organization: { slug: organization.slug, name: organization.name },
      ...place,
      cluster: sealing.state === "ready" ? sealing.publicKey : null,
    } satisfies LoginDomain;
  }
  return null;
});
