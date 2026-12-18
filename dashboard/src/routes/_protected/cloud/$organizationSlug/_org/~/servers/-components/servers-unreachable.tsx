import { useState } from "react";
import { ArrowUpCircleIcon, KeyRoundIcon, WifiOffIcon } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { docsUrl } from "#/lib/docs";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "#/components/ui/empty";
import { SSH_UPGRADE } from "#/modules/machines/installer";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";
import type { UnreachableReason } from "#/modules/runtime/runtime.collection";
import { useRoleGate } from "#/modules/organization/members.queries";
import { Spinner } from "#/components/ui/spinner";
import { UPGRADE_REFUSED, useRequestUpgrade } from "#/modules/server-upgrade/server-upgrade.hooks";
import { useQuery } from "@tanstack/react-query";
import { latestServerUpgradesQueryOptions } from "#/modules/server-upgrade/server-upgrade.queries";
import { runningServersQueryOptions } from "#/modules/machines/forget-servers.queries";
import { ForgetServersDialog, useForgetServersGate } from "../../../-components/forget-servers-dialog";

/** Why Cloud can't use a Server that answers, by which older Ployz it runs, and what its upgrade brings. */
const OLDER = {
  older_relay: "A server runs an older Ployz that Ployz Cloud can’t reach through the relay. Upgrade it from your computer, "
    + "then upgrade the rest from the Servers page.",
  predates_sealing: "A server runs a Ployz older than 0.3.3, which can’t show Ployz Cloud that it belongs to your cluster. Upgrade "
    + "it from your computer. Ployz Cloud uses it once a server that holds your cluster’s key is back online.",
} satisfies Record<Extract<UnreachableReason, "older_relay" | "predates_sealing">, string>;

const RECOVER = "ployz recover --connect ssh://USER@HOST";
const RECOVERY_DOCS = docsUrl("/docs/servers/recovery-code#when-sealed-values-are-locked");

/**
 * There is nothing to show: Cloud can't reach the cluster, or the watch dropped or came back incomplete without the
 * Server this page needs. Servers that were deleted can be forgotten from here. A Server on an older Ployz is up, so
 * it gets its upgrade over SSH rather than a Forget that would drop its data. A Server waiting for the cluster's key
 * is up too, and is used once a Server that holds the key is back, or recovered from the user's computer if none can.
 */
export function ServersUnreachable({ organizationSlug, reason = null }: {
  organizationSlug: string; reason?: UnreachableReason | "needs_upgrade" | null;
}) {
  if (reason === "awaits_key") {
    return (
      <Empty variant="first-run">
        <EmptyHeader>
          <EmptyMedia variant="icon"><KeyRoundIcon /></EmptyMedia>
          <EmptyTitle>Waiting for a server that holds your cluster’s key</EmptyTitle>
          <EmptyDescription>
            A server answers but doesn’t hold your cluster’s key yet, so Ployz Cloud can’t tell it belongs to your cluster.
            Ployz Cloud uses it once a server that holds the key is back online. Keep it running.
            If this stays while a server that holds the key is online, check the server’s daemon logs.
          </EmptyDescription>
          <EmptyDescription>
            If no server that holds the key can come back, give this one the key with your{" "}
            <a href={RECOVERY_DOCS} target="_blank" rel="noreferrer">recovery code</a>. On your computer, run:
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent className="max-w-xl text-left">
          <CopyBlock value={RECOVER} />
        </EmptyContent>
      </Empty>
    );
  }
  if (reason === "needs_upgrade") return <NeedsUpgrade organizationSlug={organizationSlug} />;
  if (reason === "older_relay" || reason === "predates_sealing") {
    return (
      <Empty variant="first-run">
        <EmptyHeader>
          <EmptyMedia variant="icon"><ArrowUpCircleIcon /></EmptyMedia>
          <EmptyTitle>Upgrade your server over SSH</EmptyTitle>
          <EmptyDescription>
            {OLDER[reason]} On your computer, run:
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent className="max-w-xl text-left">
          <CopyBlock value={SSH_UPGRADE} />
        </EmptyContent>
      </Empty>
    );
  }
  return <ForgetUnlessRunning organizationSlug={organizationSlug} />;
}

function ForgetUnlessRunning({ organizationSlug }: { organizationSlug: string }) {
  const [forgetting, setForgetting] = useState(false);
  const { allowed, reason: forgetRefused } = useForgetServersGate(organizationSlug);
  const read = useQuery(runningServersQueryOptions(organizationSlug));
  const running = read.isFetchedAfterMount && !read.isError ? read.data : undefined;
  const noneRunning = running?.length === 0;
  if (!noneRunning) {
    return (
      <Empty variant="first-run">
        <EmptyHeader>
          <EmptyMedia variant="icon"><WifiOffIcon /></EmptyMedia>
          <EmptyTitle>Can’t reach your servers right now</EmptyTitle>
          {running !== undefined && (
            <EmptyDescription>They’re still running. Check that they can reach relay.ployz.dev.</EmptyDescription>
          )}
        </EmptyHeader>
      </Empty>
    );
  }
  return (
    <Empty variant="first-run">
      <EmptyHeader>
        <EmptyMedia variant="icon"><WifiOffIcon /></EmptyMedia>
        <EmptyTitle>Can’t reach your servers right now</EmptyTitle>
        <EmptyDescription>Servers gone for good?{forgetRefused ? ` ${forgetRefused}` : ""}</EmptyDescription>
      </EmptyHeader>
      <EmptyContent>
        <Button variant="link" disabled={!allowed} onClick={() => setForgetting(true)}>Forget them and start over.</Button>
      </EmptyContent>
      <ForgetServersDialog organizationSlug={organizationSlug} open={forgetting} onOpenChange={setForgetting} />
    </Empty>
  );
}

/** The evidence is uncertain: the watch dropped or its observation is incomplete, so what shows may be out of date. */
export function ServersStaleAlert() {
  return (
    <Alert>
      <WifiOffIcon />
      <AlertTitle>Can’t reach your servers right now</AlertTitle>
      <AlertDescription>Showing what they last reported.</AlertDescription>
    </Alert>
  );
}

/** The entry runs a Ployz without live status. Cloud still upgrades it, since upgrades read the Servers another way. */
function NeedsUpgrade({ organizationSlug }: { organizationSlug: string }) {
  const gate = useRoleGate(organizationSlug, "servers:operate", UPGRADE_REFUSED);
  const latest = Object.values(useQuery(latestServerUpgradesQueryOptions(organizationSlug)).data?.servers ?? {});
  const { pending, upgrade } = useRequestUpgrade(organizationSlug, null);
  const upgrading = pending || latest.some((row) => row.outcome === "queued" || row.outcome === "running");
  return (
    <Empty variant="first-run">
      <EmptyHeader>
        <EmptyMedia variant="icon"><ArrowUpCircleIcon /></EmptyMedia>
        <EmptyTitle>Server needs upgrade</EmptyTitle>
        <EmptyDescription>
          A server runs a Ployz too old to show live status. Your services keep running. Upgrade your servers here, or
          on your computer run:
        </EmptyDescription>
      </EmptyHeader>
      <EmptyContent className="max-w-xl text-left">
        <Button disabled={!gate.allowed || upgrading} title={gate.reason} onClick={upgrade}>
          {upgrading ? <Spinner data-icon="inline-start" /> : null}{upgrading ? "Upgrading…" : "Upgrade servers"}
        </Button>
        <CopyBlock value={SSH_UPGRADE} />
      </EmptyContent>
    </Empty>
  );
}
