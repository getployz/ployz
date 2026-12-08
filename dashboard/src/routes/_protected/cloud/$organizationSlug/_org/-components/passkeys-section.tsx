import { useQuery, useQueryClient, useQueryErrorResetBoundary, useSuspenseQuery } from "@tanstack/react-query";
import { CatchBoundary, getRouteApi, type ErrorComponentProps } from "@tanstack/react-router";
import { KeyRoundIcon, MonitorIcon, TerminalIcon } from "lucide-react";
import { Suspense, useEffect, useState, type ReactNode } from "react";
import { toast } from "sonner";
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
import { endSession } from "#/modules/passkeys/browser-session";
import { endBrowserSessionServerFn } from "#/modules/passkeys/passkeys.functions";
import { useBrowserSession, useSessionOwner } from "#/modules/passkeys/use-browser-session";
import {
  passkeysQueryOptions,
  type DeviceRow,
  type PasskeyRow,
  type PasskeysView,
} from "#/modules/passkeys/passkeys.queries";
import { RelativeTime } from "#/components/relative-time";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { passkeyCopySetupQueryOptions } from "#/modules/sealing/recovery-copy.queries";
import { addPasskeyCopy } from "#/modules/sealing/use-passkey-copy";
import { toErrorMessage } from "#/lib/error-message";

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
      <SettingsSection id="passkeys" title="Passkeys and devices"
        description="What your servers accept as you."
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
          {(view) => <PasskeyList organizationSlug={organizationSlug} view={view} onAdd={() => add.mutate()} adding={add.isPending}
            thisBrowser={<ThisBrowserRow organizationSlug={organizationSlug} />} />}
        </AfterLiveTrustRead>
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

export function PasskeyList({ organizationSlug, view, onAdd, adding = false, thisBrowser }: {
  organizationSlug: string; view: PasskeysView; onAdd?: () => void; adding?: boolean; thisBrowser?: ReactNode;
}) {
  if (view.passkeys.length === 0 && view.devices.length === 0) {
    return (
      <SettingsEmpty title="No passkey yet"
        actions={onAdd === undefined ? undefined : <Button disabled={adding} onClick={onAdd}>Add a passkey</Button>}>
        Add one to approve deploys from the browser.
      </SettingsEmpty>
    );
  }
  return (
    <SettingsList label="Passkeys and devices">
      {view.passkeys.map((passkey) => (
        <SettingsListItem
          key={passkey.code}
          media={<KeyRoundIcon />}
          label={<span className="font-mono">{passkey.checkCode}</span>}
          hint={<>Passkey · {passkey.account} · Added <RelativeTime date={new Date(passkey.createdAt)} /></>}
          commit="none"
          actions={<>{passkey.recovery ? <Badge variant="outline">Recovery</Badge> : <AddRecoveryCopy organizationSlug={organizationSlug} code={passkey.code} trustedOn={passkey.servers.filter(({ approval }) => approval !== null).length} />}<TrustBadge servers={passkey.servers.map(({ server, approval }) => ({ server, trust: trustOf(approval) }))} /></>}
        >
          <UntrustedServers servers={passkey.servers.map(({ server, approval }) => ({ server, trust: trustOf(approval) }))} />
          {passkey.servers.some((server) => server.approval === null)
            ? <PasskeyTrustSteps organizationSlug={organizationSlug} passkey={passkey} from={view.approveFrom} />
            : null}
        </SettingsListItem>
      ))}
      <DeviceRows devices={view.devices} />
      {thisBrowser}
    </SettingsList>
  );
}

function AddRecoveryCopy({ organizationSlug, code, trustedOn }: { organizationSlug: string; code: string; trustedOn: number }) {
  const queryClient = useQueryClient();
  const setup = useQuery(passkeyCopySetupQueryOptions(organizationSlug)).data;
  useEffect(() => {
    void queryClient.invalidateQueries({ queryKey: passkeyCopySetupQueryOptions(organizationSlug).queryKey });
  }, [queryClient, organizationSlug, trustedOn]);
  const [adding, setAdding] = useState(false);
  const passkey = setup?.passkeys.find((candidate) => candidate.code === code);
  if (setup == null || passkey === undefined) return null;
  async function add(copySetup: NonNullable<typeof setup>, holder: NonNullable<typeof passkey>) {
    setAdding(true);
    try {
      await addPasskeyCopy(organizationSlug, copySetup, holder);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sealing", organizationSlug] }),
        queryClient.invalidateQueries({ queryKey: ["passkeys", organizationSlug] }),
      ]);
    } catch (error) {
      if (!(error instanceof PasskeyDeclined && error.problem.cancelled === true)) {
        toast.error(error instanceof PasskeyDeclined ? error.message : toErrorMessage(error, "Couldn't add a recovery copy. Try again."));
      }
    } finally {
      setAdding(false);
    }
  }
  return (
    <Button variant="outline" size="sm" disabled={adding} onClick={() => void add(setup, passkey)}>
      {adding ? <Spinner data-icon="inline-start" /> : null}
      Add recovery copy
    </Button>
  );
}

function ThisBrowserRow({ organizationSlug }: { organizationSlug: string }) {
  const session = useBrowserSession(useSessionOwner(organizationSlug));
  if (session === null) return null;
  const end = async () => {
    const signed = await endSession(session);
    const ended = await endBrowserSessionServerFn({ data: { organizationSlug, end: JSON.stringify(signed) } }).catch(() => null);
    if (ended?.everywhere !== true) {
      const until = new Date(session.expiresAt).toLocaleTimeString(undefined, { timeStyle: "short" });
      toast.message(`Ended in this browser. Some servers didn't answer, so they keep it until ${until}.`);
    }
  };
  return (
    <SettingsListItem
      media={<MonitorIcon />}
      label="This browser"
      hint={<>Deploys and server removals · Started <RelativeTime date={new Date(session.issuedAt)} /></>}
      commit="change"
      actions={<Button variant="outline" size="sm" onClick={() => void end()}>End</Button>}
    />
  );
}

function DeviceRows({ devices }: { devices: readonly DeviceRow[] }) {
  return (
    <>
      {devices.map((device) => {
        const servers = device.servers.map(({ server, trusted }) => ({ server, trust: trusted === "unanswered" ? "unanswered" as const : trusted ? "trusted" as const : "untrusted" as const }));
        return (
          <SettingsListItem
            key={device.shortCode}
            media={<TerminalIcon />}
            label={<span className="font-mono">{device.shortCode}</span>}
            hint={<>Computer · Ployz CLI {cliVersionOf(device.userAgent)} · Active <RelativeTime date={new Date(device.lastActiveAt)} /></>}
            commit="none"
            actions={<>{device.recovery ? <Badge variant="outline">Recovery</Badge> : null}<TrustBadge servers={servers} /></>}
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
    </>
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
