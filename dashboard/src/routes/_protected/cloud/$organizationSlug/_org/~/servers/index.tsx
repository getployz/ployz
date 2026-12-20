import { createFileRoute } from "@tanstack/react-router";
import { DashboardPage } from "#/components/dashboard-page";
import { useMachineRegions } from "#/modules/machines/server-regions.hooks";
import { useServers } from "#/modules/machines/use-servers";
import { NameRegions, useRegionNames } from "#/modules/machines/region-names";
import { regionNamesQueryOptions } from "#/modules/machines/region-names.queries";
import { claimsLiveQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";
import { organizationServerMetersQueryOptions } from "#/modules/metrics/metrics.queries";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { prefetchRemote } from "#/collections/route-data";
import { AddServerDialog } from "#/modules/machines/add-server/add-server-dialog";
import { FirstRun } from "./-components/first-run-card";
import { FleetHealth } from "./-components/fleet-health";
import { JoiningRow, PendingJoins, usePendingJoins } from "./-components/pending-joins";
import { SERVER_LIST, ServerRow } from "./-components/server-row";
import { serversPageState } from "./-components/servers-page-state";
import { KeyHolderCount, SealingAlerts } from "./-components/sealing-alerts";
import { ServersSkeleton } from "./-components/servers-skeleton";
import { ServersStaleAlert, ServersUnreachable } from "./-components/servers-unreachable";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_org/~/servers/",
)({
  staticData: { section: "servers" },
  loader: ({ params, context }) => prefetchRemote(
    context,
    runtimeSnapshotQueryOptions(params.organizationSlug),
    organizationServerMetersQueryOptions(params.organizationSlug),
    claimsLiveQueryOptions(params.organizationSlug),
    organizationMembersQueryOptions(params.organizationSlug),
    regionNamesQueryOptions(params.organizationSlug),
  ),
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const { state, servers, unreachableReason } = useServers(organizationSlug);
  const { labels } = useMachineRegions(organizationSlug, servers.map(({ machine }) => machine));
  const regions = useRegionNames(organizationSlug, labels);
  const page = serversPageState({ list: state, servers: servers.length });
  const members = new Set(servers.map(({ machine }) => machine.id));
  const joins = usePendingJoins(organizationSlug).filter((pending) => !members.has(pending.join.machine.id));

  return (
    <DashboardPage width="content" title="Servers" actions={page.kind === "first-run" ? null : (
      <div className="flex gap-2">
        {regions !== undefined && regions.length > 0 ? <NameRegions organizationSlug={organizationSlug} regions={regions} /> : null}
        <AddServerDialog organizationSlug={organizationSlug} label="Add server" />
      </div>
    )}>
      <SealingAlerts organizationSlug={organizationSlug} servers={servers} />
      <KeyHolderCount organizationSlug={organizationSlug} />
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
          <FleetHealth servers={servers} />
          <nav aria-label="Servers" className={SERVER_LIST}>
            {joins.filter((join) => join.cliApproving).map((pending) => <JoiningRow key={pending.join.machine.id} pending={pending} />)}
            {servers.map((server) => (
              <ServerRow
                key={server.machine.id}
                organizationSlug={organizationSlug}
                server={server}
                regions={regions}
                stale={page.stale}
              />
            ))}
          </nav>
        </>
      )}
    </DashboardPage>
  );
}
