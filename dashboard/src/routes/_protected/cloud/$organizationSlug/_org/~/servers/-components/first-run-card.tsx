import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { type ClusterNameControl, useClusterName } from "#/modules/cluster-name/cluster-name.hooks";
import { InstallCommand } from "#/modules/machines/add-server/install-command";
import { type TrafficPlanControl, useTrafficPlan } from "#/modules/organization-setup/organization-setup.hooks";

/** First run: a code made when the card opens, and the first Server's progress as it founds the Cluster. */
export function FirstRun({ organizationSlug }: { organizationSlug: string }) {
  return <FirstRunCard organizationSlug={organizationSlug} cluster={{ name: useClusterName(organizationSlug), traffic: useTrafficPlan(organizationSlug) }} />;
}

export function FirstRunCard({ organizationSlug, cluster }: {
  organizationSlug: string;
  cluster: { readonly name: ClusterNameControl; readonly traffic: TrafficPlanControl };
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>Add your first server</CardTitle>
        <CardDescription>Run this on any Linux server as root.</CardDescription>
      </CardHeader>
      <CardContent>
        <InstallCommand organizationSlug={organizationSlug} cluster={cluster} />
      </CardContent>
    </Card>
  );
}
