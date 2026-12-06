import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { clusterDomainCopy, clusterDomainStatus } from "#/modules/cluster-domain/cluster-domain";
import { checkClusterDomainNow, loadClusterDomain } from "#/modules/cluster-domain/cluster-domain.server";
import { WITHIN_CLI_REQUEST } from "#/modules/commands/define";
import type { Caller } from "#/modules/identity/actor";
import { activeCloudflareZone } from "#/modules/ingress/cloudflare.source.server";
import type { OrganizationClusterDomain } from "#/modules/cluster-domain/tables";

export const ClusterDomainShown = Schema.Struct({
  domain: Schema.NullOr(Schema.String),
  state: Schema.NullOr(Schema.Literals(["ready", "setting_up", "needs_attention"])),
  hint: Schema.NullOr(Schema.String),
  checked_at: Schema.NullOr(Schema.String),
  checking: Schema.Boolean,
});

const checkedAt = (row: OrganizationClusterDomain | null) => row?.checkedAt?.getTime() ?? null;

const untilChecked = <E, R>(read: Effect.Effect<OrganizationClusterDomain | null, E, R>, before: number | null) =>
  read.pipe(Effect.repeat({
    schedule: WITHIN_CLI_REQUEST,
    while: (row) => checkedAt(row) === before,
  }));

const shown = (row: OrganizationClusterDomain | null, checking: boolean): typeof ClusterDomainShown.Type => {
  const status = row === null ? null : clusterDomainStatus(row, new Date());
  const { message, excluded } = clusterDomainCopy(status);
  const hint = [message, excluded].filter(Boolean).join(" ");
  return {
    domain: row?.name ?? null,
    state: status === null ? null : status.state.kind === "attention" ? "needs_attention" : status.state.kind,
    hint: hint === "" ? null : hint,
    checked_at: row?.checkedAt?.toISOString() ?? null,
    checking,
  };
};

export const showClusterDomain = Effect.fn("ClusterDomain.show")(function* (caller: Caller, check: boolean) {
  const organizationId = caller.organization.id;
  const row = yield* loadClusterDomain(organizationId);
  const zone = yield* activeCloudflareZone(organizationId);
  if (zone !== null) {
    const hint = `Web traffic goes through Cloudflare, so generated addresses live under ${zone} instead.`;
    return { domain: null, state: null, hint, checked_at: null, checking: false } satisfies typeof ClusterDomainShown.Type;
  }
  if (!check || row === null) return shown(row, false);
  yield* checkClusterDomainNow(caller, { organizationSlug: caller.organization.slug });
  const after = yield* untilChecked(loadClusterDomain(organizationId), checkedAt(row));
  return shown(after, checkedAt(after) === checkedAt(row));
});
