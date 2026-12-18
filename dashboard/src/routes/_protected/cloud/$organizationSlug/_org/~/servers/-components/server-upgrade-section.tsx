import { useState } from "react";
import { useNow } from "#/lib/use-now";
import { CopyButton } from "#/components/copy-button";
import { Button } from "#/components/ui/button";
import { SettingsRow, SettingsSection, SettingsWorkspace } from "#/components/settings/settings-section";
import { type ServerStatus, upgradeStatus } from "#/modules/machines/server-status";
import { type RoleGate, useRoleGate } from "#/modules/organization/members.queries";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import { Spinner } from "#/components/ui/spinner";
import { releaseLine, rolloutRunning, serverUpgradeLine, type ServerUpgradeLine, skipReason } from "#/modules/server-upgrade/server-upgrade";
import { UPGRADE_REFUSED, useRequestUpgrade, useServerUpgradeSettings } from "#/modules/server-upgrade/server-upgrade.hooks";
import { useChannelReleases, useServerUpgrades } from "#/modules/server-upgrade/server-upgrade.queries";

/** The Ployz release this Server runs, and its one Upgrade line. */
export function ServerUpgradeSection({ machine, status, organizationSlug }: {
  machine: RuntimeMachineRecord;
  status: ServerStatus;
  organizationSlug: string;
}) {
  const version = machine.daemonVersion;
  const upgrades = useServerUpgrades(organizationSlug);
  const latest = upgrades.servers[machine.id] ?? null;
  const everyLatest = Object.values(upgrades.servers);
  const { automatic, channel } = useServerUpgradeSettings(organizationSlug);
  const serverLine = releaseLine(version);
  const { releases } = useChannelReleases(organizationSlug);
  const { pending, upgrade } = useRequestUpgrade(organizationSlug, machine);
  const now = useNow(everyLatest.some((row) => row.outcome === "queued" || row.outcome === "running"), 30_000);
  const gate = useRoleGate(organizationSlug, "servers:operate", UPGRADE_REFUSED);

  const line = serverUpgradeLine({
    version,
    status: upgradeStatus(status, machine.building),
    release: serverLine === null ? null : releases[channel][serverLine] ?? null,
    latest,
    now,
    automatic,
    rolloutRunning: rolloutRunning(everyLatest, now),
  });

  return <ServerUpgradeRow version={version} name={machine.name} line={line} gate={gate} pending={pending} onUpgrade={upgrade} />;
}

/** What the Ployz section shows for one Upgrade line. */
export function ServerUpgradeRow({ version, name, line, gate, pending, onUpgrade }: {
  version: string;
  name: string;
  line: ServerUpgradeLine;
  /** Whether your role may upgrade. */
  gate: RoleGate;
  pending: boolean;
  onUpgrade: () => void;
}) {
  const [showDetails, setShowDetails] = useState(false);
  return (
    <SettingsSection id="server-ployz" title="Ployz">
      <SettingsRow
        label="Version"
        hint={<>
          {version ? <span className="font-mono">{version}</span> : "Unknown"}
          {line === null ? null : (
            <>
              {" · "}
              {line.kind === "behind" ? (
                <><span className="font-mono">{line.release}</span> is out</>
              ) : line.kind === "when-back" ? (
                <>Upgrades to <span className="font-mono">{line.release}</span> when it’s back</>
              ) : line.kind === "upgrading" || line.kind === "queued" ? (
                <>
                  {line.kind === "queued" ? "Queued to upgrade" : "Upgrading"}
                  {line.target === null ? null : <> to <span className="font-mono">{line.target}</span></>}
                </>
              ) : line.kind === "skipped" ? (
                <><span className="font-mono">{line.target}</span> didn’t start: {skipReason(line.reason, name)}.</>
              ) : (
                <>
                  <span className="font-mono">{line.target}</span>
                  {line.outcome === "unknown" ? " may not have installed. It stopped reporting partway through." : line.nothingChanged ? " didn’t install. Nothing changed." : " didn’t install."}
                  {line.details === null ? null : (
                    <>
                      {" "}
                      <Button variant="link" size="xs" onClick={() => setShowDetails(!showDetails)}>
                        {showDetails ? "Hide details" : "Show details"}
                      </Button>
                    </>
                  )}
                </>
              )}
            </>
          )}
        </>}
        commit="none"
        control={line?.kind === "behind" && line.canUpgrade ? (
          <Button variant="outline" disabled={!gate.allowed || pending} title={gate.reason} onClick={onUpgrade}>
            {pending ? <Spinner data-icon="inline-start" /> : null}Upgrade
          </Button>
        ) : (line?.kind === "failed" || line?.kind === "skipped") && line.canRetry ? (
          <Button variant="outline" disabled={!gate.allowed || pending} title={gate.reason} onClick={() => { setShowDetails(false); onUpgrade(); }}>
            {pending ? <Spinner data-icon="inline-start" /> : null}Try again
          </Button>
        ) : null}
      />
      {line?.kind === "failed" && line.details !== null && showDetails ? (
        <SettingsWorkspace label="Last upgrade" tools={<CopyButton value={line.details} label="Copy" showLabel variant="outline" />}>
          <pre className="min-w-0 flex-1 font-mono text-sm whitespace-pre-wrap text-muted-foreground">{line.details}</pre>
        </SettingsWorkspace>
      ) : null}
    </SettingsSection>
  );
}
