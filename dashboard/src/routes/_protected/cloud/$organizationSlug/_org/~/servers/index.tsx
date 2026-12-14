import { lazy, Suspense } from "react";
import { createFileRoute } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { OPERATE_REFUSED } from "#/modules/machines/server-policy.hooks";
import { useMachineRegions } from "#/modules/machines/server-regions.hooks";
import { useServers } from "#/modules/machines/use-servers";
import { channelReleasesQueryOptions, latestServerUpgradesQueryOptions } from "#/modules/server-upgrade/server-upgrade.queries";
import { clusterIngressQueryOptions } from "#/modules/ingress/doors.queries";
import { claimsLiveQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { organizationServerMetersQueryOptions } from "#/modules/metrics/metrics.queries";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { prefetchRemote } from "#/collections/route-data";
import { AddServerDialog } from "#/modules/machines/add-server/add-server-dialog";
import { FirstRun } from "./-components/first-run-card";
import { FirstTunnelStatus } from "./-components/first-tunnel";
import { FleetHealth } from "./-components/fleet-health";
import { JoiningRow, PendingJoins, usePendingJoins } from "./-components/pending-joins";
import { SERVER_LIST, ServerRow } from "./-components/server-row";
import { serversPageState } from "./-components/servers-page-state";
import { SealingAlerts } from "./-components/sealing-alerts";
import { ServersSkeleton } from "./-components/servers-skeleton";
import { ServersStaleAlert, ServersUnreachable } from "./-components/servers-unreachable";
import { ServersUpgradeBar, useServersUpgrade } from "./-components/servers-upgrade";
import { organizationMembersQueryOptions, useRoleGate } from "#/modules/organization/members.queries";

const RenameRegionDialog = lazy(() => import("./-components/rename-region-dialog").then(({ RenameRegionDialog }) => ({ default: RenameRegionDialog })));

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_org/~/servers/",
)({
  staticData: { section: "servers" },
  loader: ({ params, context }) => prefetchRemote(
    context,
    runtimeSnapshotQueryOptions(params.organizationSlug),
    organizationServerMetersQueryOptions(params.organizationSlug),
    clusterIngressQueryOptions(params.organizationSlug),
    claimsLiveQueryOptions(params.organizationSlug),
    latestServerUpgradesQueryOptions(params.organizationSlug),
    channelReleasesQueryOptions(params.organizationSlug),
    organizationMembersQueryOptions(params.organizationSlug),
  ),
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const { state, servers, unreachableReason } = useServers(organizationSlug);
  const upgrades = useServersUpgrade(organizationSlug, servers);
  const { labels, regions } = useMachineRegions(organizationSlug, servers.map(({ machine }) => machine));
  const operate = useRoleGate(organizationSlug, "servers:operate", OPERATE_REFUSED);
  const page = serversPageState({ list: state, servers: servers.length });
  const upgrade = page.kind === "fleet" && !page.stale ? upgrades : null;
  const members = new Set(servers.map(({ machine }) => machine.id));
  const joins = usePendingJoins(organizationSlug).filter((pending) => !members.has(pending.join.machine.id));

  return (
    <DashboardPage width="content" title="Servers" actions={<>
      {upgrade === null ? null : <ServersUpgradeBar organizationSlug={organizationSlug} upgrade={upgrade} />}
      {page.kind === "fleet" && labels !== undefined && regions !== undefined && regions.length > 0
        ? <Suspense fallback={null}><RenameRegionDialog organizationSlug={organizationSlug} regions={regions} labels={labels} gate={operate} /></Suspense>
        : null}
      {page.kind === "first-run" ? null : (
        <AddServerDialog
          organizationSlug={organizationSlug}
          label={upgrade === null ? "Add server" : <span className="max-sm:sr-only">Add server</span>}
        />
      )}
    </>}>
      <SealingAlerts organizationSlug={organizationSlug} servers={servers} />
      {page.kind === "fleet" ? <FirstTunnelStatus organizationSlug={organizationSlug} /> : null}
      {page.kind === "fleet" || page.kind === "first-run" ? <PendingJoins organizationSlug={organizationSlug} joins={joins.filter((join) => !join.cliApproving)} /> : null}
      {page.kind === "loading" ? (
        <ServersSkeleton />
      ) : page.kind === "unreachable" ? (
        <ServersUnreachable organizationSlug={organizationSlug} reason={unreachableReason} />
      ) : page.kind === "first-run" ? (
        <FirstRun key={organizationSlug} organizationSlug={organizationSlug} />
      ) : (
        <>
          {page.stale ? <ServersStaleAlert /> : null}
          <FleetHealth servers={servers} upgrades={upgrade?.rows ?? new Map()} />
          <nav aria-label="Servers" className={SERVER_LIST}>
            {joins.filter((join) => join.cliApproving).map((pending) => <JoiningRow key={pending.join.machine.id} pending={pending} />)}
            {servers.map((server) => (
              <ServerRow
                key={server.machine.id}
                organizationSlug={organizationSlug}
                server={server}
                regions={regions}
                upgrade={upgrade?.rows.get(server.machine.id) ?? null}
                stale={page.stale}
              />
            ))}
          </nav>
        </>
      )}
    </DashboardPage>
  );
}
