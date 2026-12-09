import { useState } from "react";
import { MoreHorizontalIcon } from "lucide-react";
import { toast } from "sonner";
import type { EnvironmentRef } from "@ployz/sdk";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Field, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { SettingsRow, SettingsSection } from "#/components/settings/settings-section";
import { projectsQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { Schema } from "effect";
import type { MachineId } from "@ployz/sdk";
import { rustMachineIdSchema } from "#/lib/schema";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { volumeProblem } from "#/modules/volumes/approval";
import { useBackupRestore, useReplacedMounts } from "./backups.queries";
import { backupHint, backupMoment, byTier, restoredName, TIER_LABEL } from "./backup-view";
import type { Backup } from "./backups";

export type RestoreServer = { readonly id: MachineId; readonly name: string; readonly offline: boolean };

export function useRestoreServers(organizationSlug: string): readonly RestoreServer[] {
  const { machines, offline } = useRuntimeLens(organizationSlug);
  return machines.filter((machine) => machine.storage === "ready" || machine.storage === "pool")
    .map((machine) => ({ id: Schema.decodeUnknownSync(rustMachineIdSchema)(machine.id), name: machine.name, offline: offline.has(machine.id) }));
}

export type RestoreTarget = {
  readonly organizationSlug: string;
  readonly environment: EnvironmentRef | null;
  readonly origin: string;
  readonly record: string;
  readonly volumeName: string;
  readonly replaces: boolean;
  readonly servers: readonly RestoreServer[];
  readonly taken: ReadonlySet<string>;
};

export function BackupList({ backups, restore }: { backups: readonly Backup[]; restore: RestoreTarget | null }) {
  const [restoring, setRestoring] = useState<Backup | null>(null);
  return <>
    {byTier(backups).map(({ tier, backups: kept }) => (
      <SettingsSection key={tier} id={`backups-${tier}`} title={TIER_LABEL[tier]}>
        {kept.map((backup) => <SettingsRow key={backup.manifest} commit="none" label={backupMoment(backup)} hint={backupHint(backup)}
          control={restore === null ? undefined : <DropdownMenu>
            <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`Backup ${backupMoment(backup)} actions`} />}>
              <MoreHorizontalIcon />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem onClick={() => setRestoring(backup)}>Restore…</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>} />)}
      </SettingsSection>
    ))}
    {restore !== null && restoring !== null
      ? <RestoreBackupDialog target={restore} backup={restoring} onClose={() => setRestoring(null)} />
      : null}
  </>;
}

function RestoreBackupDialog({ target, backup, onClose }: { target: RestoreTarget; backup: Backup; onClose: () => void }) {
  const online = target.servers.filter((server) => !server.offline);
  const [server, setServer] = useState(online[0]?.id ?? null);
  const [name, setName] = useState(() => restoredName(target.volumeName, backup, target.taken));
  const [picked, setPicked] = useState<EnvironmentRef | null>(null);
  const environment = target.environment ?? picked;
  const restore = useBackupRestore(target.organizationSlug);
  const replaced = useReplacedMounts(target.organizationSlug, target.replaces ? target.environment : null, target.volumeName);
  const chosen = target.replaces ? replaced.data : { reviewed: null, mounts: [] };
  const moved = chosen === undefined || chosen.mounts.length === 0 ? null : [...new Set(chosen.mounts.map((mount) => mount.service))].join(", ");
  const [pending, setPending] = useState(false);
  const [problem, setProblem] = useState<Problem | null>(null);
  const shown = problem ?? (replaced.isError ? volumeProblem(replaced.error, "Couldn't read this environment. Try again.") : null);
  const clash = target.taken.has(name) ? `A volume here is already named ${name}.` : null;
  const ready = server !== null && environment !== null && name.trim() !== "" && clash === null && chosen !== undefined;

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!ready || environment === null || chosen === undefined) return;
    setPending(true);
    setProblem(null);
    restore({ environment, origin: target.origin, record: target.record, backup, server, name: name.trim(),
      replaces: chosen.reviewed === null || chosen.mounts.length === 0 ? null : { volume: target.volumeName, reviewed: chosen.reviewed } })
      .then((volume) => {
        toast(`Restoring into ${volume.name}`);
        onClose();
      }, (failed: Error) => setProblem(volumeProblem(failed, "Your servers didn't answer.")))
      .finally(() => setPending(false));
  }

  return <Dialog open onOpenChange={(open) => { if (!open && !pending) onClose(); }}>
    <DialogContent>
      <form onSubmit={submit}>
        <DialogHeader>
          <DialogTitle>Restore {target.volumeName}</DialogTitle>
          <DialogDescription>{moved === null
            ? `${backupMoment(backup)} into a new volume. Nothing mounts it.`
            : `${moved} gets a new volume with this backup's data on the next deploy. ${target.volumeName} stays, not in use.`}</DialogDescription>
        </DialogHeader>
        <FieldGroup className="py-4">
          {target.environment === null ? <EnvironmentField organizationSlug={target.organizationSlug} value={picked} onChange={setPicked} /> : null}
          <Field>
            <FieldLabel htmlFor="restore-server">Server</FieldLabel>
            <Select value={server} disabled={online.length === 0} onValueChange={(next) => setServer(online.find((candidate) => candidate.id === next)?.id ?? null)}>
              <SelectTrigger id="restore-server" aria-label="Server">
                <SelectValue>{online.find((candidate) => candidate.id === server)?.name ?? "No server online"}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {online.map((candidate) => <SelectItem key={candidate.id} value={candidate.id} label={candidate.name}>{candidate.name}</SelectItem>)}
                </SelectGroup>
              </SelectContent>
            </Select>
          </Field>
          <Field data-invalid={clash === null ? undefined : true}>
            <FieldLabel htmlFor="restore-name">Name</FieldLabel>
            <Input id="restore-name" required value={name} aria-invalid={clash === null ? undefined : true} onChange={(event) => setName(event.target.value)} />
            {clash === null ? null : <FieldError>{clash}</FieldError>}
          </Field>
          {shown === null ? null : <ProblemAlert problem={shown} organizationSlug={target.organizationSlug} from="volume" />}
        </FieldGroup>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={pending} onClick={onClose}>Cancel</Button>
          <Button type="submit" disabled={!ready || pending}>{pending ? <Spinner data-icon="inline-start" /> : null}Restore</Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>;
}

function EnvironmentField({ organizationSlug, value, onChange }: { organizationSlug: string; value: EnvironmentRef | null; onChange: (next: EnvironmentRef | null) => void }) {
  const listed = useStoreView(organizationSlug, projectsQuery());
  const places = listed.ok
    ? listed.value.projects.flatMap((project) => project.environments.map((environment) => ({ key: `${project.name}/${environment}`, ref: { project: project.name, environment }, label: `${project.name} / ${environment}` })))
    : [];
  const key = value === null ? null : `${value.project}/${value.environment}`;
  return <Field>
    <FieldLabel htmlFor="restore-environment">Environment</FieldLabel>
    <Select value={key} onValueChange={(next) => onChange(places.find((place) => place.key === next)?.ref ?? null)}>
      <SelectTrigger id="restore-environment" aria-label="Environment">
        <SelectValue placeholder="Pick an environment">{places.find((place) => place.key === key)?.label}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        <SelectGroup>
          {places.map((place) => <SelectItem key={place.key} value={place.key} label={place.label}>{place.label}</SelectItem>)}
        </SelectGroup>
      </SelectContent>
    </Select>
  </Field>;
}
