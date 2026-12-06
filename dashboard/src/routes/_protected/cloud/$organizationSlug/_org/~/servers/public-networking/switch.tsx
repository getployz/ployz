import { createFileRoute, Link } from "@tanstack/react-router";
import { ArrowLeftIcon } from "lucide-react";
import { Effect, Schema } from "effect";
import { prefetchRemote } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { clusterScopeOf, useClusterScope } from "#/modules/cluster/cluster-scope";
import { DOORS_WANTS } from "#/modules/ingress/doors.states";
import { clusterIngressQueryOptions, useClusterIngress } from "#/modules/ingress/doors.queries";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { SwitchFlow, switchTitle } from "../-components/switch-flow";
import { switching } from "../-components/public-networking";

const switchSearchSchema = Schema.Struct({
  to: Schema.optional(Schema.Literals(DOORS_WANTS).pipe(Schema.catchDecoding(() => Effect.succeedNone))),
});

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/servers/public-networking/switch")({
  staticData: { section: "servers" },
  validateSearch: Schema.toStandardSchemaV1(switchSearchSchema),
  loader: ({ params, context }) => {
    const { organizationSlug } = clusterScopeOf(params);
    return prefetchRemote(context, clusterIngressQueryOptions(organizationSlug), organizationMembersQueryOptions(organizationSlug));
  },
  component: RouteComponent,
});

function RouteComponent() {
  const scope = useClusterScope();
  const { to } = Route.useSearch();
  const { change, setup } = useClusterIngress(scope.organizationSlug);
  const direction = switching(change) && change !== null ? change.want : to ?? (setup?.state === "active" ? "public" : "tunnel");
  return (
    <DashboardPage width="content">
      <Link to="/cloud/$organizationSlug/~/servers/public-networking" params={{ organizationSlug: scope.organizationSlug }}
        className="inline-flex w-fit items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
        <ArrowLeftIcon aria-hidden className="size-4" />Public networking
      </Link>
      <h1 className="text-2xl font-semibold">{switchTitle(direction)}</h1>
      <SwitchFlow key={direction} scope={scope} to={to} />
    </DashboardPage>
  );
}
