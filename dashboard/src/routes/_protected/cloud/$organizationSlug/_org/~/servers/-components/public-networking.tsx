import { useState, type ReactNode } from "react";
import { useLiveSuspenseQuery } from "@tanstack/react-db";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useServerFn } from "@tanstack/react-start";
import { ArrowRightIcon, CloudIcon, GlobeIcon } from "lucide-react";
import { getClusterDomainCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { CopyButton } from "#/components/copy-button";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { toErrorMessage } from "#/lib/error-message";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import { cn } from "#/lib/utils";
import type { ClusterScope } from "#/modules/cluster/cluster-scope";
import { checkClusterDomainNowServerFn } from "#/modules/cluster-domain/cluster-domain.functions";
import type { PublicAddress } from "#/modules/ingress/addresses";
import {
  type CloudflareSetup,
  type ClusterIngressObservation,
  type ClusterIngressView,
  doorWords,
  holdingCount,
  type LatestDoorsChange,
  switchProblem,
  wantWords,
} from "#/modules/ingress/doors";
import type { DoorsWant } from "#/modules/ingress/doors.states";
import { switchDoorsServerFn } from "#/modules/ingress/doors.functions";
import { signSwitch } from "#/modules/ingress/switch-tap";
import { useSessionOwner } from "#/modules/passkeys/use-browser-session";
import { clusterIngressKeys, clusterIngressObservationQueryOptions, publicAddressesQueryOptions, useClusterIngress } from "#/modules/ingress/doors.queries";
import { useMemberGate } from "#/modules/organization/members.queries";
import { useTrafficPlan } from "#/modules/organization-setup/organization-setup.hooks";
import { TrafficPlanPicker } from "#/modules/organization-setup/traffic-plan-picker";
import { ClusterDomainSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/ClusterDomainSection";

export const switching = (change: LatestDoorsChange | null) => change !== null && (change.state === "pending" || change.state === "running");

/** Which way in carries traffic now, as far as the page can tell: Cloudflare once active, else the ports unless the Cluster founded closed and holds none. */
function wayIn(view: ClusterIngressView, observed: ClusterIngressObservation | null): DoorsWant | null {
  if (view.setup?.state === "active") return "tunnel";
  if (!view.foundedClosed) return "public";
  return observed !== null && holdingCount(observed.servers, "public") > 0 ? "public" : null;
}

export function PublicNetworking({ scope }: { scope: ClusterScope }) {
  const view = useClusterIngress(scope.organizationSlug);
  if (!view.hasFirstServer) return <PlannedTraffic scope={scope} />;
  return <ClusterPublicNetworking scope={scope} view={view} />;
}

function PlannedTraffic({ scope }: { scope: ClusterScope }) {
  const editable = useMemberGate(scope.organizationSlug, "servers:operate").allowed;
  return (
    <SettingsSection id="traffic" title="Traffic" description="Your first server sets this up when it joins.">
      <TrafficPlanPicker organizationSlug={scope.organizationSlug} traffic={useTrafficPlan(scope.organizationSlug)} disabled={!editable} />
    </SettingsSection>
  );
}

function ClusterPublicNetworking({ scope, view }: { scope: ClusterScope; view: ClusterIngressView }) {
  const { setup, change, foundedClosed } = view;
  const failed = change?.state === "failed";
  const observed = useQuery({
    ...clusterIngressObservationQueryOptions(scope.organizationSlug, switching(change) || failed || setup?.state === "active"),
    enabled: setup !== null || foundedClosed,
  }).data ?? null;
  const current = wayIn(view, observed);
  return (
    <>
      <SwitchBanner scope={scope} change={change} setup={setup} />
      <TrafficSection scope={scope} view={view} observed={observed} current={current} />
      <AddressesSection scope={scope} />
      {current === "tunnel" && setup !== null ? <ZoneDomainSection zone={setup.zone} /> : <HostedDomainSection scope={scope} />}
    </>
  );
}

/** A switch under way, or the one that stopped: one line, and the way on from it. */
function SwitchBanner({ scope, change, setup }: { scope: ClusterScope; change: LatestDoorsChange | null; setup: CloudflareSetup | null }) {
  const editable = useMemberGate(scope.organizationSlug, "servers:operate").allowed;
  const retry = useRetrySwitch(scope);
  if (change === null) return null;
  const params = { organizationSlug: scope.organizationSlug };
  if (switching(change)) {
    return (
      <Alert>
        <Spinner />
        <AlertTitle>Switching to {wantWords(change.want)}</AlertTitle>
        <AlertDescription>Your apps keep answering meanwhile.</AlertDescription>
        <AlertAction>
          <Button variant="outline" size="sm" nativeButton={false} render={<Link to="/cloud/$organizationSlug/~/servers/public-networking/switch" params={params} search={{}} />}>View progress</Button>
        </AlertAction>
      </Alert>
    );
  }
  if (change.state !== "failed") return null;
  const back: DoorsWant = change.want === "tunnel" ? "public" : "tunnel";
  const canRetry = editable && switchProblem(setup, change.want, change) === null;
  const canGoBack = editable && switchProblem(setup, back, change) === null;
  return (
    <Alert variant="destructive">
      <AlertTitle>The switch to {wantWords(change.want)} stopped</AlertTitle>
      <AlertDescription>{change.failure}</AlertDescription>
      {canRetry || canGoBack ? (
        <div className="mt-2 flex gap-2">
          {canRetry ? (
            <Button size="sm" disabled={retry.pending} onClick={() => retry.run(change.want)}>{retry.pending ? <Spinner data-icon="inline-start" /> : null}Retry</Button>
          ) : null}
          {canGoBack ? (
            <Button variant="outline" size="sm" nativeButton={false}
              render={<Link to="/cloud/$organizationSlug/~/servers/public-networking/switch" params={params} search={{ to: back }} />}>Switch back</Button>
          ) : null}
        </div>
      ) : null}
      {retry.refusal === null ? null : <p className="text-sm">{retry.refusal}</p>}
    </Alert>
  );
}

/** Ask for the same switch again, then follow it on its own page. */
export function useRetrySwitch(scope: ClusterScope) {
  const queryClient = useQueryClient();
  const owner = useSessionOwner(scope.organizationSlug);
  const navigate = useNavigate();
  const [pending, setPending] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const run = async (to: DoorsWant) => {
    setPending(true);
    setRefusal(null);
    try {
      const signed = await signSwitch(scope.organizationSlug, to, owner);
      await switchDoorsServerFn({ data: { organizationSlug: scope.organizationSlug, to, signed } });
      await queryClient.invalidateQueries({ queryKey: clusterIngressKeys.all });
      await navigate({ to: "/cloud/$organizationSlug/~/servers/public-networking/switch", params: { organizationSlug: scope.organizationSlug }, search: {} });
    } catch (error) {
      setRefusal(toErrorMessage(error, "Couldn't switch. Try again."));
    } finally {
      setPending(false);
    }
  };
  return { pending, refusal, run: (to: DoorsWant) => void run(to) };
}

function serverCount(observed: ClusterIngressObservation | null) {
  if (observed === null || observed.servers.length === 0) return "your servers";
  return observed.servers.length === 1 ? "1 server" : `${observed.servers.length} servers`;
}

function RouteLine({ current, observed }: { current: DoorsWant | null; observed: ClusterIngressObservation | null }) {
  if (current === null) return null;
  const hops = ["Visitors", current === "tunnel" ? "Cloudflare" : "Ports 80 and 443", serverCount(observed)];
  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      {hops.map((hop, index) => (
        <span key={hop} className="inline-flex items-center gap-1.5">
          {index === 0 ? null : <ArrowRightIcon aria-hidden className="size-3" />}
          {hop}
        </span>
      ))}
    </span>
  );
}

/** Whether a Server seen still holds the tunnel. A failed switch leaves it there, whatever the row's state says. */
const tunnelHeld = (observed: ClusterIngressObservation | null) => observed !== null && holdingCount(observed.servers, "tunnel") > 0;

/** Whether every Server was seen and none holds the tunnel, so it is the user's to delete. */
const tunnelLetGo = (observed: ClusterIngressObservation | null) => observed !== null && !observed.partial && holdingCount(observed.servers, "tunnel") === 0;

function connectedWords(setup: CloudflareSetup, observed: ClusterIngressObservation | null) {
  if (observed === null) return setup.zone;
  const connected = `${setup.zone} · ${holdingCount(observed.servers, "tunnel")} of ${observed.servers.length} servers connected`;
  return observed.partial ? `${connected} · some servers didn't answer` : connected;
}

function publicHint(current: DoorsWant | null, observed: ClusterIngressObservation | null) {
  if (observed === null) return current === "public" ? "Ports 80 and 443 open on every server." : null;
  return doorWords(observed, "public");
}

function cloudflareHint(setup: CloudflareSetup | null, observed: ClusterIngressObservation | null, moving: boolean) {
  if (setup === null) return "Serve through Cloudflare with no open ports.";
  if (setup.state === "setting_up") return setup.zone;
  if (setup.state === "set_up" && !moving) return `${setup.zone} · not carrying traffic yet`;
  if (moving || setup.state === "active" || tunnelHeld(observed)) return connectedWords(setup, observed);
  if (tunnelLetGo(observed)) return `Delete the tunnel ${setup.tunnelName} and the *.${setup.zone} record in Cloudflare.`;
  return "Serve through Cloudflare with no open ports.";
}

function TrafficSection({ scope, view, observed, current }: {
  scope: ClusterScope;
  view: ClusterIngressView;
  observed: ClusterIngressObservation | null;
  current: DoorsWant | null;
}) {
  const editable = useMemberGate(scope.organizationSlug, "servers:operate").allowed;
  const { setup, change } = view;
  const moving = switching(change);
  const params = { organizationSlug: scope.organizationSlug };
  const switchTo = (to: DoorsWant, label: string) => editable && !moving && change?.state !== "failed" && current !== to && setup?.state !== "setting_up" ? (
    <Button variant="outline" size="sm" nativeButton={false}
      render={<Link to="/cloud/$organizationSlug/~/servers/public-networking/switch" params={params} search={{ to }} />}>{label}</Button>
  ) : null;
  const badge = (door: DoorsWant): ReactNode => {
    if (moving && change?.want === door) return <Badge variant="info"><Spinner data-icon="inline-start" />Switching</Badge>;
    if (current === door && !moving) return <Badge variant="secondary">In use</Badge>;
    if (door === "tunnel" && setup?.state === "setting_up") return <Badge variant="info"><Spinner data-icon="inline-start" />Setting up</Badge>;
    if (door === "tunnel" && setup?.state === "set_up" && !moving) return <Badge variant="outline">Ready</Badge>;
    return null;
  };
  return (
    <SettingsSection id="traffic" title="Traffic" description={<RouteLine current={current} observed={observed} />}>
      <SettingsList label="Ways in">
        <SettingsListItem media={<GlobeIcon />} label="Public ports" hint={publicHint(current, observed)} commit="none"
          actions={<>{badge("public")}{switchTo("public", "Switch back")}</>} />
        <SettingsListItem media={<CloudIcon />} label="Cloudflare Tunnel" hint={cloudflareHint(setup, observed, moving)} commit="none"
          actions={<>{badge("tunnel")}{switchTo("tunnel", "Switch")}</>} />
      </SettingsList>
    </SettingsSection>
  );
}

const STATUS = {
  live: { dot: "bg-success", label: "Live" },
  setting_up: { dot: "bg-info", label: "Setting up" },
  attention: { dot: "bg-warning", label: "Needs attention" },
  undeployed: { dot: "bg-muted-foreground/40", label: "Not deployed" },
} as const;

const statusOf = (address: PublicAddress): keyof typeof STATUS => {
  if (address.undeployed) return "undeployed";
  if (address.status === "ready") return "live";
  return address.status === "setting_up" ? "setting_up" : "attention";
};

function StatusDot({ address }: { address: PublicAddress }) {
  const { dot, label } = STATUS[statusOf(address)];
  const text = (
    <span className="inline-flex items-center gap-2 text-muted-foreground">
      <span aria-hidden className={cn("size-2 shrink-0 rounded-full", dot)} />
      {label}
    </span>
  );
  if (address.reason === null || address.undeployed) return text;
  return (
    <Tooltip>
      <TooltipTrigger render={<span className="cursor-default" />}>{text}</TooltipTrigger>
      <TooltipContent>{address.reason}</TooltipContent>
    </Tooltip>
  );
}

const recordWords = (record: PublicAddress["records"][number]) => `${record.type} ${record.name} → ${record.value}`;

function AddressesSection({ scope }: { scope: ClusterScope }) {
  const { addresses, partial } = useSuspenseQuery(publicAddressesQueryOptions(scope.organizationSlug)).data;
  return (
    <SettingsSection id="addresses" title="Addresses" description={partial ? "Some environments couldn't be read, so an address may be missing." : undefined}>
      {addresses.length === 0 ? (
        <SettingsEmpty title="No public addresses">Generate one on a service's Networking tab.</SettingsEmpty>
      ) : (
        <Table aria-label="Public addresses">
          <TableHeader>
            <TableRow>
              <TableHead className="pl-4">Address</TableHead>
              <TableHead>Service</TableHead>
              <TableHead className="pr-4">Status</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {addresses.map((address) => {
              const name = address.hostname ?? address.prefix ?? "";
              const repoint = address.kind === "custom" && address.status === "needs_attention" ? address.records : [];
              return (
                <TableRow key={`${address.project}/${address.environment}/${address.kind}/${name}`}>
                  <TableCell className="pl-4 align-top whitespace-normal">
                    <span className="inline-flex flex-wrap items-center gap-2">
                      <span className="font-mono break-all">{name}{address.hostname === null ? <span className="text-muted-foreground">.…</span> : null}</span>
                      {address.kind === "custom" ? <Badge variant="outline">Custom</Badge> : null}
                    </span>
                    {repoint.map((record) => (
                      <span key={recordWords(record)} className="mt-1 flex items-center gap-1 font-mono text-xs text-muted-foreground">
                        <span className="break-all">{recordWords(record)}</span>
                        <CopyButton value={record.value} label="Copy target" size="icon-xs" />
                      </span>
                    ))}
                  </TableCell>
                  <TableCell className="align-top">
                    <Link to={ENVIRONMENT_INDEX_ROUTE_TO} params={{ organizationSlug: scope.organizationSlug, projectSlug: address.project, environmentSlug: address.environment }}
                      className="hover:underline">
                      {address.service} <span className="text-muted-foreground">· {address.environment}</span>
                    </Link>
                  </TableCell>
                  <TableCell className="pr-4 align-top"><StatusDot address={address} /></TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      )}
    </SettingsSection>
  );
}

function HostedDomainSection({ scope }: { scope: ClusterScope }) {
  const { data: rows } = useLiveSuspenseQuery(getClusterDomainCollection(scope.organizationSlug, useCollectionScope()));
  const checkNow = useServerFn(checkClusterDomainNowServerFn);
  return <ClusterDomainSection organizationSlug={scope.organizationSlug} domain={rows[0] ?? null} onCheck={() => checkNow({ data: { organizationSlug: scope.organizationSlug } })} />;
}

function ZoneDomainSection({ zone }: { zone: string }) {
  return (
    <SettingsSection id="cluster-domain" title="Domain" description="Your services get free addresses under this domain.">
      <SettingsRow label={<span className="font-mono">{zone}</span>} hint="Your Cloudflare zone." commit="none"
        control={<CopyButton value={zone} label="Copy domain" size="icon-xs" />} />
    </SettingsSection>
  );
}
