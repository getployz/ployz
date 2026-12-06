import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { clusterDomainCopy, clusterDomainStatus } from "#/modules/cluster-domain/cluster-domain";
import { checkClusterDomainNow, loadClusterDomain } from "#/modules/cluster-domain/cluster-domain.server";
import { defineCommand, WITHIN_CLI_REQUEST } from "#/modules/commands/define";
import { activeCloudflareZone } from "#/modules/ingress/cloudflare.source.server";
import type { OrganizationClusterDomain } from "#/modules/cluster-domain/tables";

const Shown = Schema.Struct({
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

const shown = (row: OrganizationClusterDomain | null, checking: boolean): typeof Shown.Type => {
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

export const clusterDomain = defineCommand({
  name: "cluster_domain",
  requires: "org:read",
  path: ["cluster", "domain"],
  about: "Show the Cluster Domain generated addresses live under, whether it is ready, and why not: no Server takes web traffic, no public IP, port 80 closed or taken, or Ingress not running. With check true, runs the check again first, as the dashboard's Check again does, and waits up to about ten seconds; if checking is still true, the check hasn't landed yet. Changes no setting",
  title: "Show the Cluster Domain's health",
  examples: ["ployz cluster domain", "ployz cluster domain --check true"],
  kind: "read",
  agents: true,
  openWorld: true,
  positional: [],
  input: Schema.Struct({
    check: Schema.optionalKey(Schema.Boolean.annotate({ description: "true runs the check again first, as the dashboard's Check again does" })),
  }),
  output: Shown,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const organizationId = caller.organization.id;
    const row = yield* loadClusterDomain(organizationId);
    const zone = yield* activeCloudflareZone(organizationId);
    if (zone !== null) {
      const hint = `Web traffic goes through Cloudflare, so generated addresses live under ${zone} instead.`;
      return { ok: true, output: { domain: null, state: null, hint, checked_at: null, checking: false } } as const;
    }
    if (input.check !== true || row === null) return { ok: true, output: shown(row, false) } as const;
    yield* checkClusterDomainNow(caller, { organizationSlug: caller.organization.slug });
    const after = yield* untilChecked(loadClusterDomain(organizationId), checkedAt(row));
    const checking = checkedAt(after) === checkedAt(row);
    if (!checking) return { ok: true, output: shown(after, false) } as const;
    return { ok: true, output: shown(after, true), message: "The check hasn't landed yet. Run ployz cluster domain to see it." } as const;
  }),
});
