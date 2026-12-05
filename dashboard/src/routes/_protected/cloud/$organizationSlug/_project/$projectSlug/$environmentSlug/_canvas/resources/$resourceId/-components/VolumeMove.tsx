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

export type MoveChoice = { readonly to: VolumeServer; readonly maxDowntimeSecs: number; readonly keepMirror: boolean };

/**
 * Move to…: pick a Server, then the move's downtime budget and whether the old Server keeps a Mirror. It stages the
 * move; the next Deploy runs it.
 */
export function VolumeMove({ service, home, homeName, servers, mirrors, onMove }: {
  service: string;
  home: MachineId;
  homeName: string;
  /** Servers with managed storage that accept Services. */
  servers: readonly VolumeServer[];
  mirrors: readonly Placed[];
  onMove: (choice: MoveChoice) => Promise<void>;
}) {
  const [to, setTo] = useState<VolumeServer | null>(null);
  const [budget, setBudget] = useState(String(DEFAULT_MAX_DOWNTIME_SECS));
  const [keepMirror, setKeepMirror] = useState(true);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const offered = servers.filter((server) => server.id !== home);
  const mirrorOn = (server: VolumeServer) => mirrors.find((mirror) => mirror.machine === server.id) ?? null;
  // A move needs the destination's Mirror, so Servers with one come first.
  const sorted = [...offered].sort((a, b) => Number(mirrorOn(b) !== null) - Number(mirrorOn(a) !== null));
  const seconds = Number(budget);
  const valid = Number.isInteger(seconds) && seconds > 0;

  function open(server: VolumeServer) {
    setTo(server);
    setBudget(String(DEFAULT_MAX_DOWNTIME_SECS));
    setKeepMirror(true);
    setError(null);
  }

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (to === null || !valid) return;
    setPending(true);
    setError(null);
    onMove({ to, maxDowntimeSecs: seconds, keepMirror })
      .then(() => setTo(null), (failed: Error) => setError(failed.message))
      .finally(() => setPending(false));
  }

  return <>
    <DropdownMenu>
      <DropdownMenuTrigger render={<Button variant="outline" disabled={offered.length === 0} />}>Move to…</DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-56">
        <DropdownMenuGroup>
        <DropdownMenuLabel>Move {service} to</DropdownMenuLabel>
        {sorted.map((server) => {
          const mirror = mirrorOn(server);
          return <DropdownMenuItem key={server.id} disabled={server.offline || mirror === null} onClick={() => open(server)}>
            {server.name}
            <span className="ml-auto pl-4 text-muted-foreground">{server.offline ? "Offline" : mirror ? `Mirror · ${mirror.state}` : "No mirror"}</span>
          </DropdownMenuItem>;
        })}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
    <Dialog open={to !== null} onOpenChange={(next) => { if (!next && !pending) setTo(null); }}>
      <DialogContent>
        <form onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>Move {service} to {to?.name}</DialogTitle>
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
            <Button type="button" variant="outline" disabled={pending} onClick={() => setTo(null)}>Cancel</Button>
            <Button type="submit" disabled={!valid || pending}>{pending ? <Spinner data-icon="inline-start" /> : null}Move</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </>;
}
