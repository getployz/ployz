import { useQueryErrorResetBoundary } from "@tanstack/react-query";
import { CatchBoundary, Link, type ErrorComponentProps } from "@tanstack/react-router";
import { InfoIcon } from "lucide-react";
import { Suspense } from "react";
import { CopyButton } from "#/components/copy-button";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { SettingsEmpty } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Skeleton } from "#/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import type { ClusterScope } from "#/modules/cluster/cluster-scope";
import { useClusterName } from "#/modules/cluster-name/cluster-name.hooks";
import { fullAddress, type PrivateAddress, shortAddress } from "#/modules/private-addresses/private-addresses";
import { usePrivateAddresses } from "#/modules/private-addresses/private-addresses.queries";

export function PrivateAddressesSection({ scope }: { scope: ClusterScope }) {
  return (
    <SettingsSection id="private-addresses" title="Private addresses">
      <CatchBoundary getResetKey={() => scope.organizationSlug} errorComponent={AddressesError}>
        <Suspense fallback={<AddressesSkeleton />}>
          <AddressTable scope={scope} />
        </Suspense>
      </CatchBoundary>
    </SettingsSection>
  );
}

function AddressTable({ scope }: { scope: ClusterScope }) {
  const { addresses, unreadable } = usePrivateAddresses(scope);
  const cluster = useClusterName(scope.organizationSlug).view.name;
  if (addresses.length === 0 && unreadable.length === 0) return <SettingsEmpty title="No services deployed yet" />;
  return (
    <div className="px-2">
      <Table aria-label="Private addresses">
        <TableHeader>
          <TableRow>
            <TableHead className="text-muted-foreground">Service</TableHead>
            <TableHead className="text-muted-foreground">
              <Tooltip>
                <TooltipTrigger render={<span className="inline-flex items-center gap-1" />}>
                  Short name
                  <InfoIcon aria-label="Where it works" className="size-3.5" />
                </TooltipTrigger>
                <TooltipContent>Works only within the same environment.</TooltipContent>
              </Tooltip>
            </TableHead>
            {cluster === null ? null : <TableHead className="text-muted-foreground">Full address</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {addresses.map((address) => (
            <AddressRow key={`${address.namespace}/${address.service}`} organizationSlug={scope.organizationSlug} address={address} cluster={cluster} />
          ))}
        </TableBody>
      </Table>
      {unreadable.length === 0 ? null : (
        <p className="px-2 pb-3 text-sm text-muted-foreground">Couldn’t read {unreadable.join(", ")}.</p>
      )}
    </div>
  );
}

function AddressRow({ organizationSlug, address, cluster }: { organizationSlug: string; address: PrivateAddress; cluster: string | null }) {
  return (
    <TableRow className="group">
      <TableCell>
        <span>{address.service}</span>
        <span className="text-muted-foreground"> · </span>
        <Link to={ENVIRONMENT_INDEX_ROUTE_TO} params={{ organizationSlug, projectSlug: address.project, environmentSlug: address.environment }}
          className="text-muted-foreground hover:underline">{address.project}/{address.environment}</Link>
      </TableCell>
      <AddressCell value={shortAddress(address)} />
      {cluster === null ? null : <AddressCell value={fullAddress(address, cluster)} />}
    </TableRow>
  );
}

function AddressCell({ value }: { value: string }) {
  return (
    <TableCell>
      <span className="inline-flex items-center gap-1">
        <span className="font-mono">{value}</span>
        <CopyButton value={value} label={`Copy ${value}`} size="icon-xs" className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100" />
      </span>
    </TableCell>
  );
}

function AddressesSkeleton() {
  return (
    <div className="flex flex-col gap-2 p-4">
      <Skeleton className="h-5 w-full" />
      <Skeleton className="h-5 w-full" />
      <Skeleton className="h-5 w-2/3" />
    </div>
  );
}

function AddressesError({ reset }: ErrorComponentProps) {
  const queries = useQueryErrorResetBoundary();
  return (
    <RouteErrorAlert title="Couldn’t load private addresses" description="Try loading them again."
      onRetry={() => { queries.reset(); reset(); }} />
  );
}
