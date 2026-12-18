import { upgradeStatus } from "#/modules/machines/server-status";
import { useNow } from "#/lib/use-now";
import { useState } from "react";
import { Settings2Icon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { buttonVariants } from "#/components/ui/button-variants";
import type { ServerListItem } from "#/modules/machines/use-servers";
import { type RoleGate, useRoleGate } from "#/modules/organization/members.queries";
import { Spinner } from "#/components/ui/spinner";
import {
  newerReleaseLine,
  releaseLine,
  serversUpgradeLine,
  serverUpgradeLines,
  type ServersUpgradeLine,
} from "#/modules/server-upgrade/server-upgrade";
import { UPGRADE_REFUSED, useRequestUpgrade, useServerUpgradeSettings } from "#/modules/server-upgrade/server-upgrade.hooks";
import { useChannelReleases, useServerUpgrades } from "#/modules/server-upgrade/server-upgrade.queries";
import { ServerUpgradesDialog } from "./server-upgrades-dialog";

/** What the Servers page shows about upgrades: the top bar's line, a newer release line, and each row's line by Machine ID. */
export function useServersUpgrade(organizationSlug: string, list: readonly ServerListItem[]) {
  const upgrades = useServerUpgrades(organizationSlug);
  const { automatic, channel } = useServerUpgradeSettings(organizationSlug);
  const { newest, releases } = useChannelReleases(organizationSlug);
  const servers = list.map(({ machine, status }) =>
    ({ id: machine.id, name: machine.name, version: machine.daemonVersion, status: upgradeStatus(status, machine.building) }));
  // ponytail: Cloud never moves a Server across release lines, so the first Server that reports a version names the line.
  const serversLine = servers.map(({ version }) => releaseLine(version)).find((line) => line !== null) ?? null;
  const release = serversLine === null ? null : releases[channel][serversLine] ?? null;
  const { pending, upgrade } = useRequestUpgrade(organizationSlug, null);
  const now = useNow(Object.values(upgrades.servers).some((row) => row.outcome === "queued" || row.outcome === "running"), 30_000);

  return {
    line: serversUpgradeLine({ servers, release, latest: upgrades.servers, now, automatic }),
    rows: serverUpgradeLines({ servers, release, latest: upgrades.servers, now, automatic }),
    newer: newerReleaseLine(serversLine, newest),
    pending,
    upgrade,
  };
}

export type ServersUpgrade = ReturnType<typeof useServersUpgrade>;

/** The top bar's upgrade controls, and the Server upgrades dialog they open. */
export function ServersUpgradeBar({ organizationSlug, upgrade }: { organizationSlug: string; upgrade: ServersUpgrade }) {
  const [settingsOpen, setSettingsOpen] = useState(false);
  const gate = useRoleGate(organizationSlug, "servers:operate", UPGRADE_REFUSED);
  return (
    <>
      <ServersUpgradeActions {...upgrade} gate={gate} onSettings={() => setSettingsOpen(true)} />
      <ServerUpgradesDialog organizationSlug={organizationSlug} open={settingsOpen} onOpenChange={setSettingsOpen} />
    </>
  );
}

const mono = (version: string) => <span className="font-mono">{version}</span>;

/** A newer release line's release notes, a rollout's progress or Upgrade, and the upgrade settings. */
export function ServersUpgradeActions({ line, newer, gate, pending, upgrade, onSettings }: {
  line: ServersUpgradeLine;
  newer: ReturnType<typeof newerReleaseLine>;
  /** Whether your role may upgrade. */
  gate: RoleGate;
  pending: boolean;
  upgrade: () => void;
  onSettings: () => void;
}) {
  return (
    <>
      {newer === null ? null : (
        <a
          href={`https://github.com/getployz/ployz/releases/tag/v${newer.release}`}
          target="_blank"
          rel="noreferrer"
          className={buttonVariants({ variant: "link" })}
        >
          Ployz {newer.name} is out
        </a>
      )}
      {line?.kind === "upgrading" ? (
        <p className="text-sm whitespace-nowrap text-muted-foreground">
          Upgrading {line.server}{line.total > 1 ? ` · ${line.at} of ${line.total}` : null}
        </p>
      ) : line?.kind === "behind" && line.canUpgrade ? (
        <Button variant="outline" disabled={!gate.allowed || pending} title={gate.reason} onClick={upgrade}>
          {pending ? <Spinner data-icon="inline-start" /> : null}Upgrade to {mono(line.release)}
        </Button>
      ) : null}
      <Button variant="ghost" size="icon" aria-label="Upgrade settings" title="Upgrade settings" onClick={onSettings}>
        <Settings2Icon />
      </Button>
    </>
  );
}
