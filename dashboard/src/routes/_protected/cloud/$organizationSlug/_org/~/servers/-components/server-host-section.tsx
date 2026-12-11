import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import type { HostPosture } from "#/modules/runtime/runtime.collection";
import { size } from "#/modules/volumes/places";

/** Under this much memory a build with no swap to fall back on can run the Server out of memory. */
const LOW_MEMORY_BYTES = 4_000_000_000;

/** What the Server reads of its host's OS setup. Only facts it read get a row. */
export function ServerHostSection({ posture, acceptsBuilds }: { posture: HostPosture | null; acceptsBuilds: boolean }) {
  if (posture === null) return null;
  const { memoryTotalBytes, swapTotalBytes, swapFreeBytes, rebootRequired, automaticUpdates, sshPasswordAuth, publicListeners } = posture;
  const rows = [
    swapTotalBytes === null ? null : (
      <SettingsRow key="swap" label="Swap" commit="none" hint={swapTotalBytes === 0 ? "None" : swapFreeBytes === null ? size(swapTotalBytes) : `${size(swapFreeBytes)} free of ${size(swapTotalBytes)}`}>
        {swapTotalBytes === 0 && acceptsBuilds && memoryTotalBytes !== null && memoryTotalBytes < LOW_MEMORY_BYTES ? (
          <p className="text-sm text-warning">Builds here can run out of memory with {size(memoryTotalBytes)} and no swap.</p>
        ) : null}
      </SettingsRow>
    ),
    rebootRequired === null ? null : (
      <SettingsRow key="reboot" label="Reboot" commit="none" hint={rebootRequired ? <span className="text-warning">Needed to finish an update</span> : "Not needed"} />
    ),
    automaticUpdates === null ? null : <SettingsRow key="updates" label="Automatic OS updates" commit="none" hint={automaticUpdates ? "On" : "Off"} />,
    sshPasswordAuth === null ? null : <SettingsRow key="ssh" label="SSH password login" commit="none" hint={sshPasswordAuth ? "Allowed" : "Off"} />,
    publicListeners === null ? null : (
      <SettingsRow key="ports" label="Open ports" commit="none" hint={publicListeners.length === 0 ? "None" : <span className="font-mono">{listenersText(publicListeners)}</span>} />
    ),
  ].filter((row) => row !== null);
  if (rows.length === 0) return null;
  return (
    <SettingsSection id="server-host" title="Host" description="What this server reports about its OS. Ployz only reads these.">
      {rows}
    </SettingsSection>
  );
}

function listenersText(listeners: NonNullable<HostPosture["publicListeners"]>) {
  const protocols = [...new Set(listeners.map(({ protocol }) => protocol))];
  return protocols
    .map((protocol) => `${protocol.toUpperCase()} ${listeners.filter((row) => row.protocol === protocol).map(({ port }) => port).join(", ")}`)
    .join(" · ");
}
