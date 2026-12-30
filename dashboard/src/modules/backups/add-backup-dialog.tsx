import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldContent, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import type { Fleet } from "#/modules/live-cluster/live-cluster";
import { liveVolumesQuery } from "#/modules/live-cluster/live-cluster.queries";
import { bucketLabel, environmentLabel } from "./backup-view";
import { placeKey } from "./backups";
import { backupTermsQuery, useChangeBackups } from "./backups.queries";

export function AddBackupDialog({ organizationSlug, fleet, onClose }: { organizationSlug: string; fleet: Fleet; onClose: () => void }) {
  const terms = useQuery(backupTermsQuery(organizationSlug)).data;
  const live = useQuery(liveVolumesQuery(fleet));
  const change = useChangeBackups(organizationSlug);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [chosen, setChosen] = useState<string | null>(null);
  const buckets = terms?.buckets ?? [];
  const bucket = buckets.length === 1 ? buckets[0] : buckets.find((place) => placeKey(place) === chosen);
  const without = terms === undefined ? undefined
    : live.data?.volumes.filter((volume) => volume.backable && !terms.backedUp.some(({ of }) => of.volume === volume.origin));
  const volumes = (without ?? []).filter(({ origin }) => picked.has(origin));
  const problem = change.error ?? live.error;

  function submit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (bucket === undefined || volumes.length === 0 || change.isPending) return;
    change.mutate({ volumes: { bucket, volumes: volumes.map(({ origin, namespace, name }) => ({ volume: origin, namespace, name })) } }, {
      onSuccess: () => {
        toast(volumes.length === 1 ? "Backup added" : "Backups added");
        onClose();
      },
    });
  }

  function toggle(origin: string, on: boolean) {
    const next = new Set(picked);
    if (on) next.add(origin);
    else next.delete(origin);
    setPicked(next);
  }

  return <Dialog open onOpenChange={(open) => { if (!open && !change.isPending) onClose(); }}>
    <DialogContent>
      <form onSubmit={submit}>
        <DialogHeader><DialogTitle>Add backup</DialogTitle></DialogHeader>
        <FieldGroup className="max-h-[60vh] overflow-y-auto py-4">
          {without === undefined && problem === null ? <p className="text-sm text-muted-foreground">Loading…</p> : null}
          {without?.length === 0 ? <p className="text-sm text-muted-foreground">Every volume your services use has a backup.</p> : null}
          {without?.map(({ origin, namespace, name }) => <Field key={origin} orientation="horizontal">
            <Checkbox id={`backup-${origin}`} checked={picked.has(origin)} disabled={change.isPending} onCheckedChange={(on) => toggle(origin, on)} />
            <FieldContent>
              <FieldLabel htmlFor={`backup-${origin}`}>{name}</FieldLabel>
              <FieldDescription>{environmentLabel(namespace)}</FieldDescription>
            </FieldContent>
          </Field>)}
          {buckets.length > 1 && without !== undefined && without.length > 0 ? <Field>
            <FieldLabel htmlFor="backup-bucket">Bucket</FieldLabel>
            <Select value={chosen} onValueChange={setChosen}>
              <SelectTrigger id="backup-bucket" className="w-full"><SelectValue>{bucket === undefined ? "Pick a bucket" : bucketLabel(bucket, buckets)}</SelectValue></SelectTrigger>
              <SelectContent>
                {buckets.map((place) => <SelectItem key={placeKey(place)} value={placeKey(place)}>{bucketLabel(place, buckets)}</SelectItem>)}
              </SelectContent>
            </Select>
          </Field> : null}
          {problem === null ? null : <FieldError>{problem.message}</FieldError>}
        </FieldGroup>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={change.isPending} onClick={onClose}>Cancel</Button>
          <Button type="submit" disabled={bucket === undefined || volumes.length === 0 || change.isPending}>
            {change.isPending ? <Spinner data-icon="inline-start" /> : null}Add backup
          </Button>
        </DialogFooter>
      </form>
    </DialogContent>
  </Dialog>;
}
