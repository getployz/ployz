import { useState } from "react";
import type { MoveSource } from "@ployz/sdk";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { toErrorMessage } from "#/lib/error-message";
import { DESTINATION_REFUSED } from "#/modules/service-move/service-move";
import { useMoveChoices } from "#/modules/service-move/service-move.queries";

export function MoveServiceDialog({ subject, open, onOpenChange, onMove }: {
  subject: { readonly organizationSlug: string; readonly environmentId: string; readonly service: string };
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onMove: (from: string, to: string) => void;
}) {
  const [picked, setPicked] = useState<string | null>(null);
  const [pair, setPair] = useState<{ readonly from: string; readonly to: string } | null>(null);
  const choices = useMoveChoices(subject, { enabled: open });
  const sources: readonly MoveSource[] = choices.data ?? [];
  const source = sources.length === 1 ? sources[0] : sources.find(({ server }) => server.id === picked);
  const from = source?.server.id ?? null;
  const destinations = source?.destinations ?? [];
  const eligible = (id: string) => destinations.some(({ server, refused }) => server.id === id && refused === undefined);
  const to = pair !== null && pair.from === from && eligible(pair.to) ? pair.to : null;
  const nameOf = (id: string | null, servers: readonly { readonly id: string; readonly name: string }[]) => servers.find((server) => server.id === id)?.name;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>{`Move ${subject.service}`}</DialogTitle>
        </DialogHeader>
        {sources.length > 1 ? (
          <Field>
            <FieldLabel>From</FieldLabel>
            <Select value={from} onValueChange={setPicked}>
              <SelectTrigger aria-label="From"><SelectValue placeholder="Pick a server">{nameOf(from, sources.map(({ server }) => server))}</SelectValue></SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {sources.map(({ server }) => <SelectItem key={server.id} value={server.id} label={server.name}>{server.name}</SelectItem>)}
                </SelectGroup>
              </SelectContent>
            </Select>
          </Field>
        ) : null}
        <Field data-invalid={choices.isError || undefined}>
          <FieldLabel>To</FieldLabel>
          <Select value={to} disabled={from === null} onValueChange={(next) => setPair(from === null || next === null ? null : { from, to: next })}>
            <SelectTrigger aria-label="To">
              <SelectValue placeholder={choices.isFetching ? "Loading…" : "Pick a server"}>{nameOf(to, destinations.map(({ server }) => server))}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                {destinations.map(({ server, refused }) => (
                  <SelectItem key={server.id} value={server.id} label={server.name} disabled={refused !== undefined}>
                    {refused === undefined ? server.name : `${server.name}, ${DESTINATION_REFUSED[refused].toLowerCase()}`}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
          {choices.isError ? <FieldError>{toErrorMessage(choices.error, "Couldn't read the servers.")}</FieldError> : null}
          {choices.isSuccess && sources.length === 0 ? <FieldError>No copy to move.</FieldError> : null}
        </Field>
        <DialogFooter>
          <DialogClose render={<Button variant="outline" />}>Cancel</DialogClose>
          <Button disabled={from === null || to === null} onClick={() => {
            if (from === null || to === null) return;
            onOpenChange(false);
            onMove(from, to);
          }}>Move</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
