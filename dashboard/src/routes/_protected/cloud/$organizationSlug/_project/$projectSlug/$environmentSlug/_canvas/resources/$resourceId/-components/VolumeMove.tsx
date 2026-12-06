import { useState } from "react";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Field, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import type { MachineId, Placed } from "@ployz/sdk";
import { DEFAULT_MAX_DOWNTIME_SECS } from "#/modules/volumes/move";
import type { VolumeServer } from "./VolumeMirrors";

export type MoveChoice = { readonly service: string; readonly to: VolumeServer; readonly maxDowntimeSecs: number; readonly keepMirror: boolean };

export function VolumeMove({ service, home, homeName, servers, mirrors, onMove }: {
  service: string | null;
  home: MachineId;
  homeName: string;
  servers: readonly VolumeServer[];
  mirrors: readonly Placed[];
  onMove: (choice: MoveChoice) => Promise<void>;
}) {
  const [asked, setAsked] = useState<{ readonly service: string; readonly to: VolumeServer } | null>(null);
  const [budget, setBudget] = useState(String(DEFAULT_MAX_DOWNTIME_SECS));
  const [keepMirror, setKeepMirror] = useState(true);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const offered = servers.filter((server) => server.id !== home);
  const mirrorOn = (server: VolumeServer) => mirrors.find((mirror) => mirror.machine === server.id) ?? null;
  const sorted = [...offered].sort((a, b) => Number(mirrorOn(b) !== null) - Number(mirrorOn(a) !== null));
  const seconds = Number(budget);
  const valid = Number.isInteger(seconds) && seconds > 0;

  function open(moved: string, server: VolumeServer) {
    setAsked({ service: moved, to: server });
    setBudget(String(DEFAULT_MAX_DOWNTIME_SECS));
    setKeepMirror(true);
    setError(null);
  }

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (asked === null || !valid) return;
    setPending(true);
    setError(null);
    onMove({ ...asked, maxDowntimeSecs: seconds, keepMirror })
      .then(() => setAsked(null), (failed: Error) => setError(failed.message))
      .finally(() => setPending(false));
  }

  return <>
    {service === null ? null : <DropdownMenu>
      <DropdownMenuTrigger render={<Button variant="outline" disabled={offered.length === 0} />}>Move to…</DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-56">
        <DropdownMenuGroup>
        <DropdownMenuLabel>Move {service} to</DropdownMenuLabel>
        {sorted.map((server) => {
          const mirror = mirrorOn(server);
          return <DropdownMenuItem key={server.id} disabled={server.offline || mirror === null} onClick={() => open(service, server)}>
            {server.name}
            <span className="ml-auto pl-4 text-muted-foreground">{server.offline ? "Offline" : mirror ? `Mirror · ${mirror.state}` : "No mirror"}</span>
          </DropdownMenuItem>;
        })}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>}
    <Dialog open={asked !== null} onOpenChange={(next) => { if (!next && !pending) setAsked(null); }}>
      <DialogContent>
        <form onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>Move {asked?.service} to {asked?.to.name}</DialogTitle>
          </DialogHeader>
          <FieldGroup className="py-4">
            <Field data-invalid={valid ? undefined : true}>
              <FieldLabel htmlFor="move-budget">Downtime budget (seconds)</FieldLabel>
              <Input id="move-budget" type="number" min="1" step="1" required value={budget} aria-invalid={valid ? undefined : true}
                onChange={(event) => setBudget(event.target.value)} />
              {valid ? null : <FieldError>Enter whole seconds, at least 1.</FieldError>}
            </Field>
            <Field orientation="horizontal">
              <Checkbox id="move-keep-mirror" checked={keepMirror} onCheckedChange={(on) => setKeepMirror(on === true)} />
              <FieldLabel htmlFor="move-keep-mirror">Keep {homeName} as a mirror</FieldLabel>
            </Field>
            {error ? <FieldError>{error}</FieldError> : null}
          </FieldGroup>
          <DialogFooter>
            <Button type="button" variant="outline" disabled={pending} onClick={() => setAsked(null)}>Cancel</Button>
            <Button type="submit" disabled={!valid || pending}>{pending ? <Spinner data-icon="inline-start" /> : null}Move</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </>;
}
