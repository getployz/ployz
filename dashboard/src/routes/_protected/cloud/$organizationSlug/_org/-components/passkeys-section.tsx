import { useQueryErrorResetBoundary, useSuspenseQuery } from "@tanstack/react-query";
import { CatchBoundary, getRouteApi, type ErrorComponentProps } from "@tanstack/react-router";
import { KeyRoundIcon } from "lucide-react";
import { Suspense } from "react";
import { RouteErrorAlert } from "#/components/route-error-alert";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { AddPasskeyFailed } from "#/modules/passkeys/add-passkey-failed";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import { useAddPasskey } from "#/modules/passkeys/use-add-passkey";
import { passkeysQueryOptions, type PasskeyRow, type PasskeysView, trustedEverywhere } from "#/modules/passkeys/passkeys.queries";
import { RelativeTime } from "#/components/relative-time";

const organizationRoute = getRouteApi("/_protected/cloud/$organizationSlug");

/**
 * Passkeys that let you approve changes from this browser. Adding one here only files it; each row says whether your
 * Servers trust it, and how to approve it on all of them when some don't.
 */
export function PasskeysSection() {
  const { organizationSlug } = organizationRoute.useParams();
  const { access } = organizationRoute.useLoaderData();
  return access === "member" ? <MemberPasskeys organizationSlug={organizationSlug} /> : null;
}

function MemberPasskeys({ organizationSlug }: { organizationSlug: string }) {
  const { add, failure } = useAddPasskey();
  return (
    <SettingsSection id="passkeys" title="Passkeys"
      description="Yours in every organization you belong to. Each server decides whether it trusts one."
      action={(
        <Button variant="outline" size="sm" disabled={add.isPending} onClick={() => add.mutate()}>
          Add passkey
        </Button>
      )}>
      {failure === null ? null : <AddPasskeyFailed message={failure} />}
      {/* Each Server is asked live what it says of a passkey, so the list lands after the page. */}
      <CatchBoundary getResetKey={() => organizationSlug} errorComponent={PasskeyListError}>
        <Suspense fallback={<Skeleton className="h-12 w-full" />}>
          <MemberPasskeyList organizationSlug={organizationSlug} />
        </Suspense>
      </CatchBoundary>
    </SettingsSection>
  );
}

function MemberPasskeyList({ organizationSlug }: { organizationSlug: string }) {
  const { data } = useSuspenseQuery(passkeysQueryOptions(organizationSlug));
  return <PasskeyList view={data} />;
}

function PasskeyListError({ reset }: ErrorComponentProps) {
  const queries = useQueryErrorResetBoundary();
  return (
    <RouteErrorAlert title="Passkeys couldn’t load" description="Your passkeys are unavailable right now. Try loading them again."
      onRetry={() => { queries.reset(); reset(); }} />
  );
}

export function PasskeyList({ view }: { view: PasskeysView }) {
  if (view.passkeys.length === 0) return null;
  return (
    <SettingsList label="Passkeys">
      {view.passkeys.map((passkey) => (
        <SettingsListItem
          key={passkey.code}
          media={<KeyRoundIcon />}
          label={<span className="font-mono">{passkey.code}</span>}
          hint={<>{passkey.account} · Added <RelativeTime date={new Date(passkey.createdAt)} /></>}
          commit="none"
          actions={<TrustBadge passkey={passkey} />}
        >
          {passkey.servers.some((server) => server.approval === null)
            ? <ApproveFrom checkCode={passkey.checkCode} from={view.approveFrom} />
            : null}
        </SettingsListItem>
      ))}
    </SettingsList>
  );
}

/** How many Servers trust the passkey. It approves on a Server only once that Server lists it. */
function TrustBadge({ passkey }: { passkey: PasskeyRow }) {
  const answered = passkey.servers.filter((server) => server.approval !== "unanswered");
  const trusting = answered.filter((server) => server.approval !== null);
  if (answered.length === 0) return <Badge variant="warning">No server answered</Badge>;
  if (trustedEverywhere(passkey)) {
    return <Badge variant="success">{passkey.servers.length === 1 ? `Trusted on ${passkey.servers[0]?.server}` : "Trusted on every server"}</Badge>;
  }
  if (trusting.length === 0) return <Badge variant="outline">Not yet approved</Badge>;
  return <Badge variant="warning">Trusted on {trusting.length} of {passkey.servers.length} servers</Badge>;
}

/** The one command that approves the passkey on every Server, and the trusted device of yours to run it on. */
function ApproveFrom({ checkCode, from }: { checkCode: string; from: PasskeysView["approveFrom"] }) {
  return (
    <div className="flex flex-col gap-2 pt-2">
      <p className="text-sm text-muted-foreground">
        {from === null
          ? "Approve it from a device your servers trust:"
          : <>Approve it from device <span className="font-mono">{from.device}</span>, active <RelativeTime date={new Date(from.lastActiveAt)} />:</>}
      </p>
      <CopyBlock value={`ployz device approve ${checkCode}`} />
    </div>
  );
}

