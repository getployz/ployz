import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { ClusterDomainShown, showClusterDomain } from "#/modules/cluster-domain/cluster-domain.shown.server";
import { clusterNameView } from "#/modules/cluster-name/cluster-name";
import { readClusterName } from "#/modules/cluster-name/cluster-name.server";
import { defineCommand } from "#/modules/commands/define";
import { holdingCount } from "#/modules/ingress/doors";
import { observeClusterIngress, readClusterIngress } from "#/modules/ingress/doors.server";
import { CLOUDFLARE_SETUP_STATES, DOORS_STAGES, DOORS_STATES } from "#/modules/ingress/doors.states";
import { observePrivateAccess } from "#/modules/private-access/private-access.server";

const WebTraffic = Schema.Literals(["public", "cloudflare"]);

const Shown = Schema.Struct({
  name: Schema.NullOr(Schema.String),
  domain: ClusterDomainShown,
  web_traffic: Schema.Literals(["public", "cloudflare", "closed"]),
  cloudflare: Schema.NullOr(Schema.Struct({ state: Schema.Literals(CLOUDFLARE_SETUP_STATES), zone: Schema.String, tunnel: Schema.String })),
  switch: Schema.NullOr(Schema.Struct({
    to: WebTraffic,
    state: Schema.Literals(DOORS_STATES),
    stage: Schema.NullOr(Schema.Literals(DOORS_STAGES)),
    failure: Schema.NullOr(Schema.String),
  })),
  private_access: Schema.Literals(["on", "off"]),
  servers: Schema.Array(Schema.Struct({
    name: Schema.String,
    doors: Schema.Array(Schema.Literals(["public", "tunnel"])),
    router: Schema.Literals(["running", "stopped", "none"]),
  })),
  partial: Schema.Boolean.annotate({ description: "Some Servers didn't answer, so servers, doors and private_access may be incomplete" }),
});

export const clusterShow = defineCommand({
  name: "cluster_show",
  requires: "servers:read",
  path: ["cluster", "show"],
  about: "Show the Cluster's name; its Cluster Domain and why it isn't ready (no Server takes web traffic, no public IP, port 80 closed or taken, or Ingress not running); where web traffic goes and any switch under way; which Doors each Server opens; and Private Access. With check true, checks the Cluster Domain again first, as the dashboard's Check again does, and waits up to about ten seconds; if domain.checking is still true, the check hasn't landed yet. Changes no setting",
  title: "Show the Cluster",
  examples: ["ployz cluster show", "ployz cluster show --check true"],
  kind: "read",
  agents: true,
  openWorld: true,
  positional: [],
  input: Schema.Struct({
    check: Schema.optionalKey(Schema.Boolean.annotate({ description: "true checks the Cluster Domain again first, as the dashboard's Check again does" })),
  }),
  output: Shown,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const organizationId = caller.organization.id;
    const [row, domain, ingress, observed, access] = yield* Effect.all([
      readClusterName(organizationId),
      showClusterDomain(caller, input.check === true),
      readClusterIngress(organizationId),
      observeClusterIngress(organizationId),
      observePrivateAccess(organizationId),
    ], { concurrency: "unbounded" });
    const { setup, change, foundedClosed, hasFirstServer } = ingress;
    const doors = new Map(observed?.servers.map((server) => [server.id, server.doors]));
    const seen = observed !== null && observed.servers.length > 0 ? observed.servers : null;
    const held = seen === null ? (foundedClosed ? "closed" : "public")
      : holdingCount(seen, "public") > 0 ? "public" : holdingCount(seen, "tunnel") > 0 ? "cloudflare" : "closed";
    const output: typeof Shown.Type = {
      name: clusterNameView(row, caller.organization.slug, hasFirstServer ? "online" : "unfounded").name,
      domain,
      web_traffic: setup?.state === "active" ? "cloudflare" : held,
      cloudflare: setup === null ? null : { state: setup.state, zone: setup.zone, tunnel: setup.tunnelName },
      switch: change === null ? null : {
        to: change.want === "tunnel" ? "cloudflare" : "public",
        state: change.state,
        stage: change.state === "running" ? change.stage : null,
        failure: change.state === "failed" ? change.failure : null,
      },
      private_access: access?.servers.some((server) => server.router !== "none") === true ? "on" : "off",
      servers: (access?.servers ?? []).map((server) => ({ name: server.name, doors: doors.get(server.id) ?? [], router: server.router })),
      partial: observed === null || access === null || observed.partial || access.partial,
    };
    if (!domain.checking) return { ok: true, output } as const;
    return { ok: true, output, message: "The check hasn't landed yet. Run ployz cluster show to see it." } as const;
  }),
});
