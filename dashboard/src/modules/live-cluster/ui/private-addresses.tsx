import { placeOf } from "@ployz/sdk/config";
import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { CopyButton } from "#/components/copy-button";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { useFleet, useLiveCluster, useLiveNamespaces } from "../live-cluster-provider";
import { clusterNameQuery } from "../live-cluster.queries";

/**
 * Each Service's private addresses, read by this browser from the Servers: its short name, which works within its
 * Environment, and the long one that names its Namespace and the Cluster, once the Cluster has a name.
 */
export function PrivateAddresses({ organizationSlug }: { organizationSlug: string }) {
  return (
    <SettingsSection id="private-addresses" title="Private addresses" description="Where your services reach each other.">
      <Addresses organizationSlug={organizationSlug} />
    </SettingsSection>
  );
}

function Addresses({ organizationSlug }: { organizationSlug: string }) {
  const { state, connect } = useLiveCluster();
  const read = useLiveNamespaces();
  const cluster = useQuery(clusterNameQuery(useFleet())).data ?? null;
  if (state.kind !== "open") {
    return (
      <SettingsEmpty title={state.kind === "no_servers" ? "No servers yet" : "Connect to your servers to list them"}
        actions={state.kind === "no_servers" ? null : (
          <Button variant="outline" size="sm" disabled={state.kind === "approving"} onClick={connect}>
            {state.kind === "approving" ? <Spinner data-icon="inline-start" /> : null}
            Connect with passkey
          </Button>
        )}>
        {state.kind === "failed" ? <ProblemAlert problem={state.problem} organizationSlug={organizationSlug} from="deploy" /> : null}
      </SettingsEmpty>
    );
  }
  if (read.data === undefined) return <SettingsEmpty title="Reading your servers…" />;
  const services = read.data.services.flatMap((service) => {
    const place = placeOf(service.namespace);
    return place.kind === "environment" ? [{ ...service, project: place.project, environment: place.environment }] : [];
  });
  if (services.length === 0) return <SettingsEmpty title="No services deployed yet" />;
  return (
    <div className="px-2">
      <Table aria-label="Private addresses">
        <TableHeader>
          <TableRow>
            <TableHead>Service</TableHead>
            <TableHead>In its environment</TableHead>
            {cluster === null ? null : <TableHead>From anywhere in the cluster</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {services.map((service) => (
            <TableRow key={`${service.namespace}/${service.name}`}>
              <TableCell>
                <span>{service.name}</span>
                <span className="text-muted-foreground"> · </span>
                <Link to={ENVIRONMENT_INDEX_ROUTE_TO} className="text-muted-foreground hover:underline"
                  params={{ organizationSlug, projectSlug: service.project, environmentSlug: service.environment }}>
                  {service.project}/{service.environment}
                </Link>
              </TableCell>
              <Address value={`${service.name}.internal`} />
              {cluster === null ? null : <Address value={`${service.name}.${service.namespace}.${cluster}.ployz.internal`} />}
            </TableRow>
          ))}
        </TableBody>
      </Table>
      {read.data.complete ? null : <p className="px-2 pb-3 text-sm text-muted-foreground">A server didn't answer, so this list may miss a service.</p>}
    </div>
  );
}

function Address({ value }: { value: string }) {
  return (
    <TableCell>
      <span className="inline-flex items-center gap-1">
        <span className="font-mono text-xs">{value}</span>
        <CopyButton value={value} variant="ghost" size="icon-xs" aria-label={`Copy ${value}`} />
      </span>
    </TableCell>
  );
}
