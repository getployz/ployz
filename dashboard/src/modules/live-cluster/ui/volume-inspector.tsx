import type { DockerVolume } from "@ployz/sdk";
import { VolumeBackup } from "#/modules/backups/volume-backup";
import { CanvasInspectorHeader } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import { volumeName } from "../environment-model";
import type { LiveService } from "../live-cluster";
import { useServerName } from "../live-cluster-provider";

const GIB = 1024 ** 3;

/** One Volume copy as its Server lists it, and the Services here that mount it. */
export function VolumeInspector({ params, volume, services }: {
  params: { organizationSlug: string; projectSlug: string; environmentSlug: string };
  volume: DockerVolume;
  services: ReadonlyArray<LiveService>;
}) {
  const serverName = useServerName();
  const name = volumeName(volume);
  const mounting = services.filter((service) => service.copies.some((copy) =>
    copy.machine_id === volume.id.machine_id && (copy.resolved_spec.volumes ?? []).some((mounted) => JSON.stringify(mounted).includes(volume.id.name))));
  const storage = volume.storage;
  return (
    <div className="flex h-full flex-col">
      <CanvasInspectorHeader params={params}><h2 className="truncate text-base font-semibold">{name}</h2></CanvasInspectorHeader>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 p-4 text-sm">
        <dt className="text-muted-foreground">Server</dt><dd>{serverName(volume.id.machine_id)}</dd>
        <dt className="text-muted-foreground">Name on the server</dt><dd className="break-all font-mono text-xs">{volume.id.name}</dd>
        <dt className="text-muted-foreground">Storage</dt>
        <dd>{storage.kind === "provisioned" ? `Managed, ${(storage.used_bytes / GIB).toFixed(1)} of ${Math.round(storage.bound_bytes / GIB)} GB used` : "Plain Docker volume"}</dd>
        <dt className="text-muted-foreground">Mounted by</dt>
        <dd>{mounting.length === 0 ? "No service here" : mounting.map((service) => service.name).join(", ")}</dd>
        <dt className="text-muted-foreground">Backup</dt>
        <dd><VolumeBackup organizationSlug={params.organizationSlug} docker={volume.id.name} /></dd>
      </dl>
    </div>
  );
}
