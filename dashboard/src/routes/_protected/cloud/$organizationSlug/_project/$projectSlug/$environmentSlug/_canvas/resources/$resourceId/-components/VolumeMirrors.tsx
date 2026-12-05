import { useState } from "react";
import { toErrorMessage } from "#/lib/error-message";
import type { MachineId, Placed, Places } from "@ployz/sdk";
import { MoreHorizontalIcon, PlusIcon } from "lucide-react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Empty, EmptyDescription } from "#/components/ui/empty";
import { FieldError } from "#/components/ui/field";
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "#/components/ui/item";
import { Spinner } from "#/components/ui/spinner";
import { cn } from "#/lib/utils";
import { DOT_CLASSES, notInUseOn, placeLook, usedText } from "#/modules/volumes/places";
import type { VolumePlaces } from "#/modules/volumes/volumes.queries";

export type VolumeServer = { readonly id: MachineId; readonly name: string; readonly offline: boolean };

/** A Volume's Mirrors tab: where its data lives, each Mirror's state, and adding or removing one. */
export function VolumeMirrors({ volumeName, places, servers, addMirror, removeMirror }: {
  volumeName: string;
  places: VolumePlaces;
  /** Servers with managed storage, which can hold a Mirror. */
  servers: readonly VolumeServer[];
  addMirror: { run: (to: string) => Promise<void>; pending: boolean };
  removeMirror: { run: (mirror: Placed) => Promise<void>; pending: boolean };
}) {
  const [removing, setRemoving] = useState<Placed | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [removeError, setRemoveError] = useState<string | null>(null);
  if (places.status === "loading") return <Empty variant="placeholder"><EmptyDescription>Waiting for your servers.</EmptyDescription></Empty>;
  if (places.status === "unread") return <Empty variant="placeholder"><EmptyDescription>{places.message}</EmptyDescription></Empty>;
  if (places.places === null) return <Empty variant="placeholder"><EmptyDescription>Deploy first.</EmptyDescription></Empty>;
  const where = places.places;
  const held = new Set<string | null>([where.machine, ...where.mirrors.map((mirror) => mirror.machine)]);
  const offered = servers.filter((server) => !held.has(server.id));
  const run = (work: Promise<void>) => { setError(null); work.catch((failed: Error) => setError(failed.message)); };

  return <div className="flex flex-col gap-4">
    <ItemGroup role="list" aria-label="Copies" className="gap-1">
      {where.server === null && where.silent.length > 0 ? null : <Home places={where} />}
      {where.mirrors.map((mirror) => {
        const look = placeLook(mirror);
        return <Item key={mirror.slot} role="listitem" variant="outline" size="sm">
          <Dot dot={look.dot} />
          <ItemContent>
            <ItemTitle>{mirror.server}</ItemTitle>
            <ItemDescription>Mirror</ItemDescription>
          </ItemContent>
          <ItemActions>
            <span className={cn("inline-flex items-center gap-1.5 text-sm", look.dot === "destructive" ? "text-destructive" : "text-muted-foreground")}>
              {look.busy ? <Spinner aria-hidden /> : null}{mirror.state}
            </span>
            <DropdownMenu>
              <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${mirror.server} actions`} />}>
                <MoreHorizontalIcon />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem variant="destructive" onClick={() => setRemoving(mirror)}>Remove mirror</DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </ItemActions>
        </Item>;
      })}
      {where.not_in_use.map((kept) => <Item key={`kept-${kept.server}`} role="listitem" variant="outline" size="sm">
        <Dot dot={null} />
        <ItemContent>
          <ItemTitle>{kept.server}</ItemTitle>
          <ItemDescription>{notInUseOn(where) === null ? `Not in use · ${kept.why}` : "Not in use"}</ItemDescription>
        </ItemContent>
      </Item>)}
      {/* A Mirror's own row already reads Not answering for its Server. */}
      {where.silent.filter((silent) => !where.mirrors.some((mirror) => mirror.server === silent.server)).map((silent) => <Item key={`silent-${silent.server}`} role="listitem" variant="outline" size="sm">
        <Dot dot="destructive" />
        <ItemContent>
          <ItemTitle>{silent.server}</ItemTitle>
          <ItemDescription>{silent.why.charAt(0).toUpperCase() + silent.why.slice(1)}</ItemDescription>
        </ItemContent>
      </Item>)}
    </ItemGroup>
    {offered.length > 0 && notInUseOn(where) === null ? <DropdownMenu>
      <DropdownMenuTrigger render={<Button variant="outline" className="self-start" disabled={addMirror.pending} />}>
        {addMirror.pending ? <Spinner data-icon="inline-start" /> : <PlusIcon data-icon="inline-start" />}Add mirror
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start">
        <DropdownMenuGroup>
        <DropdownMenuLabel>Mirror {volumeName} on</DropdownMenuLabel>
        {offered.map((server) => <DropdownMenuItem key={server.id} disabled={server.offline} onClick={() => run(addMirror.run(server.name))}>
          {server.name}{server.offline ? <span className="ml-auto text-muted-foreground">Offline</span> : null}
        </DropdownMenuItem>)}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu> : null}
    {error ? <FieldError>{error}</FieldError> : null}
    <ConfirmDialog open={removing !== null} onOpenChange={(open) => { if (!open) { setRemoving(null); setRemoveError(null); } }} variant="destructive"
      title="Remove mirror" actionLabel="Remove" pendingLabel="Authenticating"
      description={removing ? <>
        <p>{`${volumeName}'s mirror on ${removing.server} will move to ${removing.server}'s Trash.`}</p>
        {removeError ? <FieldError>{removeError}</FieldError> : null}
      </> : null}
      onConfirm={async () => {
        if (removing === null) return;
        setRemoveError(null);
        try {
          await removeMirror.run(removing);
          setRemoving(null);
        } catch (failed) {
          setRemoveError(toErrorMessage(failed, "Your servers didn't answer."));
        }
      }} />
  </div>;
}

/** The Server that writes the Volume, first in its list. */
function Home({ places }: { places: Places }) {
  if (notInUseOn(places) !== null) return null;
  if (places.server === null) {
    return <Item role="listitem" variant="outline" size="sm">
      <Dot dot="warning" />
      <ItemContent><ItemTitle>No server writes it</ItemTitle></ItemContent>
    </Item>;
  }
  const used = usedText(places);
  return <Item role="listitem" variant="outline" size="sm">
    <Dot dot={places.in_use === null ? null : "success"} />
    <ItemContent>
      <ItemTitle>{places.server}</ItemTitle>
      <ItemDescription>{places.in_use === null ? "Not in use" : `In use by ${places.in_use}`}</ItemDescription>
    </ItemContent>
    {places.warning || used ? <ItemActions>
      <span className={cn("text-sm", places.warning ? "text-warning" : "text-muted-foreground")}>{places.warning ?? used}</span>
    </ItemActions> : null}
  </Item>;
}

function Dot({ dot }: { dot: keyof typeof DOT_CLASSES | null }) {
  return <span aria-hidden="true" className={cn("size-2 shrink-0 rounded-full", dot === null ? "border border-muted-foreground" : DOT_CLASSES[dot])} />;
}
