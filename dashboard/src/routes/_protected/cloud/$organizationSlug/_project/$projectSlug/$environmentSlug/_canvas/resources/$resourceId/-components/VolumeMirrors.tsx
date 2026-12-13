import { useState } from "react";
import type { MachineId, Placed, Places } from "@ployz/sdk";
import { MoreHorizontalIcon, PlusIcon, RefreshCwIcon } from "lucide-react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuLabel, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Empty, EmptyDescription } from "#/components/ui/empty";
import { FieldError } from "#/components/ui/field";
import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemTitle } from "#/components/ui/item";
import { Spinner } from "#/components/ui/spinner";
import { cn } from "#/lib/utils";
import type { RoleGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { type Approved, useKeptApproval, volumeProblem } from "#/modules/volumes/approval";
import { DOT_CLASSES, notInUseOn, placeLook, usedText } from "#/modules/volumes/places";
import type { VolumePlaces } from "#/modules/volumes/volumes.queries";

export type VolumeServer = { readonly id: MachineId; readonly name: string; readonly offline: boolean };

export function VolumeMirrors({ organizationSlug, volumeName, places, servers, addMirror, refresh, removeMirror, removeGate }: {
  organizationSlug: string;
  volumeName: string;
  places: VolumePlaces;
  servers: readonly VolumeServer[];
  addMirror: { run: (to: string) => Promise<void>; pending: boolean };
  refresh: { run: (writer: MachineId, mirror: Placed) => Promise<void>; pending: boolean; gate: RoleGate };
  removeMirror: { approve: (mirror: Placed) => Promise<Approved<string>>; send: (mirror: Placed, approval: string) => Promise<void> };
  removeGate: RoleGate;
}) {
  const [removing, setRemoving] = useState<Placed | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [removeProblem, setRemoveProblem] = useState<Problem | null>(null);
  const removal = useKeptApproval<string>();
  if (places.status === "loading") return <Empty variant="placeholder"><EmptyDescription>Waiting for your servers.</EmptyDescription></Empty>;
  if (places.status === "unread") return <Empty variant="placeholder"><EmptyDescription>{places.message}</EmptyDescription></Empty>;
  if (places.places === null) return <Empty variant="placeholder"><EmptyDescription>Deploy first.</EmptyDescription></Empty>;
  const where = places.places;
  const writer = where.machine;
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
            <ItemDescription>{mirror.ready_when === null ? "Mirror" : `Mirror · ${mirror.ready_when}`}</ItemDescription>
          </ItemContent>
          <ItemActions>
            <span className={cn("inline-flex items-center gap-1.5 text-sm", look.dot === "destructive" ? "text-destructive" : "text-muted-foreground")}>
              {look.busy ? <Spinner aria-hidden /> : null}{mirror.state}
            </span>
            {writer === null ? null : <Button variant="ghost" size="icon-sm" aria-label={`Refresh ${mirror.server} now`}
              title={refresh.gate.reason ?? "Refresh now"} disabled={!refresh.gate.allowed || refresh.pending}
              onClick={() => run(refresh.run(writer, mirror))}>
              <RefreshCwIcon />
            </Button>}
            <DropdownMenu>
              <DropdownMenuTrigger render={<Button variant="ghost" size="icon-sm" aria-label={`${mirror.server} actions`} />}>
                <MoreHorizontalIcon />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="min-w-56">
                {removeGate.allowed ? null : <DropdownMenuGroup><DropdownMenuLabel>{removeGate.reason}</DropdownMenuLabel></DropdownMenuGroup>}
                <DropdownMenuItem variant="destructive" disabled={!removeGate.allowed} onClick={() => setRemoving(mirror)}>Remove mirror</DropdownMenuItem>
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
        {offered.map((server) => <DropdownMenuItem key={server.id} disabled={server.offline} onClick={() => run(addMirror.run(server.id))}>
          {server.name}{server.offline ? <span className="ml-auto text-muted-foreground">Offline</span> : null}
        </DropdownMenuItem>)}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu> : null}
    {error ? <FieldError>{error}</FieldError> : null}
    <ConfirmDialog open={removing !== null} variant="destructive"
      onOpenChange={(open) => {
        if (open) return;
        setRemoving(null);
        setRemoveProblem(null);
        removal.drop();
      }}
      title="Remove mirror" actionLabel={removal.retrying ? "Try again" : "Remove"} pendingLabel={removal.sending ? "Removing…" : undefined}
      description={removing ? `${volumeName}'s mirror on ${removing.server} moves to ${removing.server}'s Trash.` : null}
      failure={removeProblem === null ? null : <ProblemAlert problem={removeProblem} organizationSlug={organizationSlug} from="volume" />}
      onConfirm={async () => {
        if (removing === null) return;
        setRemoveProblem(null);
        try {
          await removal.run(removing.slot, { approve: () => removeMirror.approve(removing), send: (approval) => removeMirror.send(removing, approval) });
          setRemoving(null);
        } catch (failed) {
          setRemoveProblem(volumeProblem(failed, "Your servers didn't answer."));
        }
      }} />
  </div>;
}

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
