import { useQueryErrorResetBoundary, useSuspenseQuery } from "@tanstack/react-query";
import { CatchBoundary, getRouteApi, type ErrorComponentProps } from "@tanstack/react-router";
import { KeyRoundIcon, TerminalIcon } from "lucide-react";
import { Suspense, type ReactNode } from "react";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Alert, AlertTitle } from "#/components/ui/alert";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { AddPasskeyFailed } from "#/modules/passkeys/add-passkey-failed";
import { AskToBeTrusted } from "#/modules/passkeys/ask-trust";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import type { SecurityFrom } from "#/modules/passkeys/passkey-trouble";
import { useAddPasskey } from "#/modules/passkeys/use-add-passkey";
import {
  passkeysQueryOptions,
  type DeviceRow,
  type PasskeyRow,
  type PasskeysView,
} from "#/modules/passkeys/passkeys.queries";
import { RelativeTime } from "#/components/relative-time";

const organizationRoute = getRouteApi("/_protected/cloud/$organizationSlug");

export function PasskeysSection({ from }: { from?: SecurityFrom }) {
  const { organizationSlug } = organizationRoute.useParams();
  const { access } = organizationRoute.useLoaderData();
  return access === "member" ? <MemberKeys organizationSlug={organizationSlug} from={from} /> : null;
}

function MemberKeys({ organizationSlug, from }: { organizationSlug: string; from: SecurityFrom | undefined }) {
  const { add, failure, filing } = useAddPasskey();
  return (
    <>
      <SettingsSection id="passkeys" title="Passkeys"
        description="Your passkey approves deploys, joins and secrets from the browser, on the servers that trust it."
        action={(
          <Button variant={from === undefined ? "outline" : "default"} size="sm" disabled={add.isPending} onClick={() => add.mutate()}>
            {filing ? <Spinner data-icon="inline-start" /> : null}
            Add passkey
          </Button>
        )}>
        {from !== undefined && failure === null
          ? <Alert><AlertTitle>Add a passkey in this browser, or use the device that has yours.</AlertTitle></Alert>
          : null}
        {failure === null ? null : <AddPasskeyFailed message={failure} />}
        <AfterLiveTrustRead organizationSlug={organizationSlug}>
          {(view) => <PasskeyList organizationSlug={organizationSlug} view={view} onAdd={() => add.mutate()} adding={add.isPending} />}
        </AfterLiveTrustRead>
      </SettingsSection>
      <SettingsSection id="devices" title="Devices"
        description={<>Computers you signed in with <span className="font-mono">ployz login</span>. A trusted one has full access to your servers.</>}>
        <AfterLiveTrustRead organizationSlug={organizationSlug}>{(view) => <DeviceList devices={view.devices} />}</AfterLiveTrustRead>
      </SettingsSection>
    </>
  );
}

function AfterLiveTrustRead({ organizationSlug, children }: { organizationSlug: string; children: (view: PasskeysView) => ReactNode }) {
  return (
    <CatchBoundary getResetKey={() => organizationSlug} errorComponent={KeysError}>
      <Suspense fallback={<Skeleton className="h-12 w-full" />}>
        <LiveTrustRead organizationSlug={organizationSlug}>{children}</LiveTrustRead>
      </Suspense>
    </CatchBoundary>
  );
}

function LiveTrustRead({ organizationSlug, children }: { organizationSlug: string; children: (view: PasskeysView) => ReactNode }) {
  const { data } = useSuspenseQuery(passkeysQueryOptions(organizationSlug));
  return children(data);
}

function KeysError({ reset }: ErrorComponentProps) {
  const queries = useQueryErrorResetBoundary();
  return (
    <RouteErrorAlert title="Couldn’t load this list" description="Try loading it again."
      onRetry={() => { queries.reset(); reset(); }} />
  );
}

export function PasskeyList({ organizationSlug, view, onAdd, adding = false }: { organizationSlug: string; view: PasskeysView; onAdd?: () => void; adding?: boolean }) {
  if (view.passkeys.length === 0) {
    return (
      <SettingsEmpty title="No passkey yet"
        actions={onAdd === undefined ? undefined : <Button disabled={adding} onClick={onAdd}>Add a passkey</Button>}>
        Add one to approve deploys from the browser.
      </SettingsEmpty>
    );
  }
  return (
    <SettingsList label="Passkeys">
      {view.passkeys.map((passkey) => (
        <SettingsListItem
          key={passkey.code}
          media={<KeyRoundIcon />}
          label={<span className="font-mono">{passkey.checkCode}</span>}
          hint={<>{passkey.account} · Added <RelativeTime date={new Date(passkey.createdAt)} /></>}
          commit="none"
          actions={<>{passkey.recovery ? <Badge variant="outline">Recovery</Badge> : null}<TrustBadge servers={passkey.servers.map(({ server, approval }) => ({ server, trust: trustOf(approval) }))} /></>}
        >
          <UntrustedServers servers={passkey.servers.map(({ server, approval }) => ({ server, trust: trustOf(approval) }))} />
          {passkey.servers.some((server) => server.approval === null)
            ? <PasskeyTrustSteps organizationSlug={organizationSlug} passkey={passkey} from={view.approveFrom} />
            : null}
        </SettingsListItem>
      ))}
    </SettingsList>
  );
}

export function DeviceList({ devices }: { devices: readonly DeviceRow[] }) {
  if (devices.length === 0) {
    return (
      <SettingsEmpty title="No devices yet">
        Run <span className="font-mono">ployz login</span> on your computer to add one.
      </SettingsEmpty>
    );
  }
  return (
    <SettingsList label="Devices">
      {devices.map((device) => {
        const servers = device.servers.map(({ server, trusted }) => ({ server, trust: trusted === "unanswered" ? "unanswered" as const : trusted ? "trusted" as const : "untrusted" as const }));
        return (
          <SettingsListItem
            key={device.shortCode}
            media={<TerminalIcon />}
            label={<span className="font-mono">{device.shortCode}</span>}
            hint={<>Ployz CLI {cliVersionOf(device.userAgent)} · Active <RelativeTime date={new Date(device.lastActiveAt)} /></>}
            commit="none"
            actions={<TrustBadge servers={servers} />}
          >
            <UntrustedServers servers={servers} />
            {servers.some(({ trust }) => trust === "untrusted")
              ? (
                <p className="pt-2 text-sm text-muted-foreground">
                  Run <span className="font-mono">ployz login</span> on that computer and approve it with your passkey.
                </p>
              )
              : null}
          </SettingsListItem>
        );
      })}
    </SettingsList>
  );
}

type Trust = "trusted" | "untrusted" | "unanswered";
type ServerAnswer = { readonly server: string; readonly trust: Trust };

const trustOf = (approval: PasskeyRow["servers"][number]["approval"]): Trust =>
  approval === "unanswered" ? "unanswered" : approval === null ? "untrusted" : "trusted";

function TrustBadge({ servers }: { servers: readonly ServerAnswer[] }) {
  if (servers.length === 0) return <Badge variant="outline">No servers yet</Badge>;
  const answered = servers.filter(({ trust }) => trust !== "unanswered");
  const trusting = answered.filter(({ trust }) => trust === "trusted");
  if (answered.length === 0) return <Badge variant="warning">No server answered</Badge>;
  if (trusting.length === servers.length) {
    return <Badge variant="success">{servers.length === 1 ? `Trusted on ${servers[0]?.server}` : "Trusted on every server"}</Badge>;
  }
  if (trusting.length === 0) return <Badge variant="warning">Not trusted yet</Badge>;
  return <Badge variant="warning">Trusted on {trusting.length} of {servers.length} servers</Badge>;
}

const SHOWN_SERVERS = 5;

function UntrustedServers({ servers }: { servers: readonly ServerAnswer[] }) {
  if (servers.length < 2) return null;
  const missing = servers.filter(({ trust }) => trust !== "trusted");
  if (missing.length === 0 || missing.length === servers.length) return null;
  const shown = missing.slice(0, SHOWN_SERVERS);
  return (
    <ul className="flex flex-wrap gap-1.5 pt-2" aria-label="Servers that don't trust it">
      {shown.map(({ server, trust }) => (
        <li key={server}>
          <Badge variant="outline">{server} · {trust === "untrusted" ? "Not trusted" : "Didn't answer"}</Badge>
        </li>
      ))}
      {missing.length > shown.length ? <li><Badge variant="outline">{missing.length - shown.length} more</Badge></li> : null}
    </ul>
  );
}

function PasskeyTrustSteps({ organizationSlug, passkey, from }: { organizationSlug: string; passkey: PasskeyRow; from: PasskeysView["approveFrom"] }) {
  return (
    <div className="flex flex-col gap-2 pt-2">
      <p className="text-sm text-muted-foreground">
        {from === null
          ? "Approve it from a device your servers trust:"
          : <>Approve it from device <span className="font-mono">{from.device}</span>, active <RelativeTime date={new Date(from.lastActiveAt)} />:</>}
      </p>
      <CopyBlock value={`ployz device approve ${passkey.checkCode}`} />
      {from === null
        ? (
          <Collapsible className="flex flex-col gap-2">
            <CollapsibleTrigger render={<Button variant="link" size="sm" className="self-start" />}>
              No trusted device? Add it on each server instead
            </CollapsibleTrigger>
            <CollapsibleContent>
              <CopyBlock value={`sudo ployz key add ${passkey.installLine}`} />
            </CollapsibleContent>
          </Collapsible>
        )
        : null}
      <AskToBeTrusted organizationSlug={organizationSlug} passkey={passkey} />
    </div>
  );
}

const CLI_USER_AGENT = /^ployz-cli\/(\S+)/;
const cliVersionOf = (userAgent: string | null) => userAgent?.match(CLI_USER_AGENT)?.[1] ?? null;
