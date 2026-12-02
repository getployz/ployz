import { useState } from "react";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { toErrorMessage } from "#/lib/error-message";
import { DESTINATION_REFUSED } from "#/modules/service-move/service-move";
import { useMoveDestinations } from "#/modules/service-move/service-move.queries";

type Server = { readonly id: string; readonly name: string };

/** Move one copy of a Service: from a Server it runs on (asked only when there are several) to another. */
export function MoveServiceDialog({ subject, holding, open, onOpenChange, onMove }: {
  subject: { readonly organizationSlug: string; readonly environmentId: string; readonly service: string };
  /** The Servers that run a copy. */
  holding: readonly Server[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onMove: (from: string, to: string) => void;
}) {
  const [from, setFrom] = useState<string | null>(holding.length === 1 ? holding[0]?.id ?? null : null);
  const [to, setTo] = useState<string | null>(null);
  const destinations = useMoveDestinations({ ...subject, from: open ? from : null });
  const choices = destinations.data ?? [];
  const nameOf = (id: string | null, servers: readonly Server[]) => servers.find((server) => server.id === id)?.name;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>{`Move ${subject.service}`}</DialogTitle>
        </DialogHeader>
        {holding.length > 1 ? (
          <Field>
            <FieldLabel>From</FieldLabel>
            <Select value={from} onValueChange={(next) => { setFrom(next); setTo(null); }}>
              <SelectTrigger aria-label="From"><SelectValue placeholder="Pick a server">{nameOf(from, holding)}</SelectValue></SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {holding.map((server) => <SelectItem key={server.id} value={server.id} label={server.name}>{server.name}</SelectItem>)}
                </SelectGroup>
              </SelectContent>
            </Select>
          </Field>
        ) : null}
        <Field data-invalid={destinations.isError || undefined}>
          <FieldLabel>To</FieldLabel>
          <Select value={to} disabled={from === null || !destinations.isSuccess} onValueChange={setTo}>
            <SelectTrigger aria-label="To">
              <SelectValue placeholder={destinations.isFetching ? "Loading…" : "Pick a server"}>{nameOf(to, choices.map(({ server }) => server))}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                {choices.map(({ server, refused }) => (
                  <SelectItem key={server.id} value={server.id} label={server.name} disabled={refused !== undefined}>
                    {refused === undefined ? server.name : `${server.name}, ${DESTINATION_REFUSED[refused].toLowerCase()}`}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
          {destinations.isError ? <FieldError>{toErrorMessage(destinations.error, "Couldn't read the servers.")}</FieldError> : null}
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
