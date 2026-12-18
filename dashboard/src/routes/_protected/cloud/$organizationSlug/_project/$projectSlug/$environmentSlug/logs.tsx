import { createFileRoute } from "@tanstack/react-router";
import { streamRemote } from "#/collections/route-data";
import { logHistoryStatusQueryOptions } from "#/modules/runtime/log-history.queries";
import { ContainerLogs } from "./-components/logs/container-logs";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/logs",
)({
  staticData: { section: "logs" },
  loader: ({ context, params }) => {
    streamRemote(context, logHistoryStatusQueryOptions(params.organizationSlug));
  },
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug, projectSlug, environmentSlug } = Route.useParams();
  return (
    <div className="flex h-full min-h-0 flex-col gap-4 p-4">
      <h1 className="text-2xl font-semibold">Logs</h1>
      <ContainerLogs selection={{ organizationSlug, projectSlug, environmentSlug }} />
    </div>
  );
}
