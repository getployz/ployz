import { useState } from "react";
import { CloudflareTunnelDialog } from "#/modules/ingress/cloudflare-tunnel-dialog";
import { useTrafficPlan } from "#/modules/organization-setup/organization-setup.hooks";
import { TrafficPlanPicker } from "#/modules/organization-setup/traffic-plan-picker";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Item, ItemContent, ItemGroup, ItemTitle } from "#/components/ui/item";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import {
  type CloudflareSetup,
  type ClusterIngressObservation,
  type ClusterIngressView,
  doorWords,
  holdingCount,
  type LatestDoorsChange,
  switchProblem,
  switchProgress,
} from "#/modules/ingress/doors";
import type { DoorsWant } from "#/modules/ingress/doors.states";
import { setUpCloudflareServerFn, switchDoorsServerFn } from "#/modules/ingress/doors.functions";
import {
  clusterIngressKeys,
  clusterIngressObservationQueryOptions,
  reviewDoorsSwitchQueryOptions,
  useClusterIngress,
} from "#/modules/ingress/doors.queries";
import { useMemberGate } from "#/modules/organization/members.queries";


/**
 * Web traffic: before the first Server, the plan it founds with; after, whether the Cluster takes it on public ports or
 * through a Cloudflare tunnel, and the switch between them.
 */
export function WebTrafficSection({ organizationSlug }: { organizationSlug: string }) {
  const view = useClusterIngress(organizationSlug);
  return view.hasFirstServer ? <ClusterWebTraffic organizationSlug={organizationSlug} view={view} /> : <PlannedWebTraffic organizationSlug={organizationSlug} />;
}

function PlannedWebTraffic({ organizationSlug }: { organizationSlug: string }) {
  const editable = useMemberGate(organizationSlug, "servers:operate").allowed;
  return (
    <SettingsSection id="web-traffic" title="Web traffic" description="Your first server sets this up when it joins.">
      <TrafficPlanPicker organizationSlug={organizationSlug} traffic={useTrafficPlan(organizationSlug)} disabled={!editable} />
    </SettingsSection>
  );
}

function ClusterWebTraffic({ organizationSlug, view }: { organizationSlug: string; view: ClusterIngressView }) {
  const queryClient = useQueryClient();
  const editable = useMemberGate(organizationSlug, "servers:operate").allowed;
  const { setup, change, foundedClosed } = view;
  const switching = change !== null && (change.state === "pending" || change.state === "running");
  const failure = change !== null && change.state === "failed" ? change.failure : null;
  const observed = useQuery({
    ...clusterIngressObservationQueryOptions(organizationSlug, switching || failure !== null || setup?.state === "active"),
    enabled: setup !== null || foundedClosed,
  }).data ?? null;
  const [settingUp, setSettingUp] = useState(false);
  const [reviewing, setReviewing] = useState<DoorsWant | null>(null);
  const progress = switchProgress(change);
  const refresh = () => queryClient.invalidateQueries({ queryKey: clusterIngressKeys.all });
  const onCloudflare = setup?.state === "active";
  const canSwitchBack = setup !== null && switchProblem(setup, "public", change) === null && (onCloudflare || change?.state === "failed");
  const publicInUse = !foundedClosed || (observed !== null && holdingCount(observed.servers, "public") > 0);

  return (
    <SettingsSection id="web-traffic" title="Web traffic">
      <SettingsRow
        label="Public ports"
        hint={publicHint(setup, foundedClosed, observed, switching)}
        commit="none"
        control={canSwitchBack ? (
          editable ? <Button type="button" variant="outline" size="sm" disabled={switching} onClick={() => setReviewing("public")}>Switch back</Button> : null
        ) : onCloudflare || switching || !publicInUse ? null : <Badge variant="info">In use</Badge>}
      />
      <SettingsRow
        label="Cloudflare Tunnel"
        hint={cloudflareHint(setup, observed, switching)}
        commit="none"
        control={cloudflareControl({ setup, change, switching, editable, settingUp, onSetUp: () => setSettingUp(true), onSwitch: () => setReviewing("tunnel") })}
      >
        {failure === null ? null : <p role="alert" className="text-sm text-destructive">{failure}</p>}
        {progress === null ? null : (
          <p role="status" className="flex items-center gap-2 text-sm text-muted-foreground"><Spinner />{progress.step === 0 ? `${progress.label}…` : `${progress.label}. Step ${progress.step} of 3.`}</p>
        )}
      </SettingsRow>
      <CloudflareTunnelDialog organizationSlug={organizationSlug} open={settingUp} onOpenChange={setSettingUp} submitLabel="Set up"
        onZone={async ({ token, zone }) => {
          try {
            await setUpCloudflareServerFn({ data: { organizationSlug, token, zone } });
          } finally {
            void refresh();
          }
        }} />
      {reviewing === null ? null : (
        <SwitchDialog
          organizationSlug={organizationSlug}
          to={reviewing}
          onOpenChange={(open) => {
            if (!open) setReviewing(null);
          }}
          onConfirm={async () => {
            try {
              await switchDoorsServerFn({ data: { organizationSlug, to: reviewing } });
              await refresh();
              setReviewing(null);
            } catch (error) {
              toast.error(toErrorMessage(error, "Couldn't switch web traffic. Try again."));
            }
          }}
        />
      )}
    </SettingsSection>
  );
}

/** Whether a Server seen still holds the tunnel. A failed switch leaves it there, whatever the row's state says. */
const tunnelHeld = (observed: ClusterIngressObservation | null) => observed !== null && holdingCount(observed.servers, "tunnel") > 0;

/** Whether every Server was seen and none holds the tunnel, so it is the user's to delete. A Server not seen may still hold it. */
const tunnelLetGo = (observed: ClusterIngressObservation | null) => observed !== null && !observed.partial && holdingCount(observed.servers, "tunnel") === 0;

const connectedWords = (setup: CloudflareSetup, observed: ClusterIngressObservation | null) => {
  if (observed === null) return setup.zone;
  const connected = `${setup.zone} · ${holdingCount(observed.servers, "tunnel")} of ${observed.servers.length} servers connected`;
  return observed.partial ? `${connected} · some servers didn't answer` : connected;
};

/**
 * What the Servers show of their ports, once seen. A switch under way or one that failed reads as the Doors stand, not
 * as it was meant to end, and the tunnel is left for the user to delete only once no Server holds it.
 */
function publicHint(setup: CloudflareSetup | null, foundedClosed: boolean, observed: ClusterIngressObservation | null, switching: boolean) {
  if (setup === null && !foundedClosed) return "Ports 80 and 443 open on every server.";
  if (setup === null) return doorWords(observed, "public") ?? "Checking your servers…";
  if (setup.state === "left" && !switching && tunnelLetGo(observed)) return `Delete the tunnel ${setup.tunnelName} and the *.${setup.zone} record in Cloudflare.`;
  return doorWords(observed, "public") ?? "Checking your servers…";
}

/** What the Servers show of the tunnel, once seen, the same way. */
function cloudflareHint(setup: CloudflareSetup | null, observed: ClusterIngressObservation | null, switching: boolean) {
  if (setup === null) return "Serve through Cloudflare with no open ports.";
  if (setup.state === "setting_up") return `Setting up on ${setup.zone}…`;
  if (switching || setup.state === "active" || tunnelHeld(observed)) return connectedWords(setup, observed);
  if (setup.state === "left") return "Serve through Cloudflare with no open ports.";
  return `Tunnel ready on ${setup.zone}`;
}

function cloudflareControl({ setup, change, switching, editable, settingUp, onSetUp, onSwitch }: {
  setup: CloudflareSetup | null;
  change: LatestDoorsChange | null;
  switching: boolean;
  editable: boolean;
  settingUp: boolean;
  onSetUp: () => void;
  onSwitch: () => void;
}) {
  const canSwitch = setup !== null && switchProblem(setup, "tunnel", change) === null;
  if (setup?.state === "active" && !canSwitch) return switching ? null : <Badge variant="info">In use</Badge>;
  if (!editable) return null;
  if (setup === null || setup.state === "left" || setup.state === "setting_up") {
    return <Button type="button" variant="outline" size="sm" disabled={settingUp || switching || setup?.state === "setting_up"} onClick={onSetUp}>Set up</Button>;
  }
  return <Button type="button" size="sm" disabled={switching} onClick={onSwitch}>Review and switch</Button>;
}

function SwitchDialog({ organizationSlug, to, onOpenChange, onConfirm }: {
  organizationSlug: string;
  to: DoorsWant;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => Promise<void>;
}) {
  const review = useQuery(reviewDoorsSwitchQueryOptions(organizationSlug, to));
  const moves = review.data?.moves ?? [];
  const kept = review.data?.kept ?? [];
  const toCloudflare = to === "tunnel";
  return (
    <ConfirmDialog
      open
      onOpenChange={onOpenChange}
      title={toCloudflare ? "Switch to Cloudflare Tunnel?" : "Switch back to public ports?"}
      description={(
        <div className="flex flex-col gap-4">
          <p>{toCloudflare ? "Expect a short interruption." : "This opens ports 80 and 443 on every server. Expect a short interruption."}</p>
          {review.isPending ? <p role="status">Checking addresses…</p> : null}
          {review.isError ? <p role="alert">Couldn't list the addresses that change. The switch checks again before it moves any.</p> : null}
          {review.data?.gap ? <p role="alert">{review.data.gap}</p> : null}
          {moves.length === 0 ? null : (
            <>
              <p>These addresses change. The old ones stop working.</p>
              <ItemGroup aria-label="Addresses that move" className="max-h-72 overflow-y-auto text-foreground">
                {moves.map(({ from, to: next }) => (
                  <Item key={from} variant="outline" size="xs" data-row={from}>
                    <ItemContent className="min-w-0">
                      <ItemTitle className="font-mono break-words">{from} → {next}</ItemTitle>
                    </ItemContent>
                  </Item>
                ))}
              </ItemGroup>
            </>
          )}
          {kept.length === 0 ? null : (
            <>
              <p>These custom domains stay. Update their DNS records after the switch.</p>
              <ItemGroup aria-label="Custom domains that stay" className="max-h-72 overflow-y-auto text-foreground">
                {kept.map((hostname) => (
                  <Item key={hostname} variant="outline" size="xs" data-row={hostname}>
                    <ItemContent className="min-w-0">
                      <ItemTitle className="font-mono break-words">{hostname}</ItemTitle>
                    </ItemContent>
                  </Item>
                ))}
              </ItemGroup>
            </>
          )}
        </div>
      )}
      actionLabel="Switch"
      pendingLabel="Switching"
      variant={moves.length > 0 ? "destructive" : "default"}
      onConfirm={onConfirm}
    />
  );
}
