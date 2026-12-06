import { useState, useTransition } from "react";
import type { ConfigCommand, EnvironmentRef, RowId, SecretValue, SyncRow } from "@ployz/sdk";
import { toast } from "sonner";
import { HardDriveIcon, PackageIcon } from "lucide-react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { plural } from "#/lib/plural";
import { cn } from "#/lib/utils";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { nodeName } from "#/modules/config-store/store-branches";
import { useStoreBusy } from "#/modules/config-store/store-pending";
import { syncPicks, syncSections } from "#/modules/config-store/store-sync";
import { receivingEnvironment, servicesQuery, syncQuery, useCachedStoreView, useStoreView } from "#/modules/config-store/store-view.queries";
import { receivingService, receivingValues } from "#/modules/config-store/store-variables";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { useSealing } from "#/modules/sealing/use-sealing";

/**
 * "Sync from": what another Environment of the Project would bring into this one (`into`), one row each as the Store
 * words it, ticked. Unticking a new node leaves its rows out with it. What lands is staged in `into`; nothing deploys.
 * A secret comes by name only: typed here, its value is sealed for `into` in this browser, else it arrives Not set.
 * A row that changed since it was read stays out and shows as it is now; the rest land.
 */
export function SyncDialog({ organizationSlug, into, from: first, places, onClose }: {
  organizationSlug: string; into: EnvironmentRef;
  /** Where it syncs from first, and every place the picker offers. */
  from: string; places: readonly string[];
  onClose: () => void;
}) {
  const writer = useStoreWriter(organizationSlug);
  const scope = useCollectionScope();
  const sealing = useSealing(organizationSlug);
  const [from, setFrom] = useState(first);
  // The open dialog stays up while the picked place's rows load.
  const [, startTransition] = useTransition();
  const view = useStoreView(organizationSlug, syncQuery({ project: into.project, environment: from }, into.environment ?? ""));
  const [unticked, setUnticked] = useState<ReadonlySet<RowId>>(new Set());
  // Values typed for secrets `into` lacks: sent with the Sync, never shown back.
  const [values, setValues] = useState<Readonly<Partial<Record<RowId, string>>>>({});
  // The rows the last Sync found changed since they were read.
  const [clashed, setClashed] = useState<ReadonlySet<RowId>>(new Set());
  const pending = useStoreBusy(organizationSlug, into).has("syncing");
  const rows = view.ok ? view.value.rows : [];
  const picked = syncPicks(rows, unticked);
  const pickedRows = new Set(picked.map((row) => row.row));
  const name = into.environment ?? "";
  // Only while sealing shows ready does the dialog watch `into`'s Services, to hold a value for a Service new there.
  const receiver = useCachedStoreView(organizationSlug, sealing.state === "ready" ? servicesQuery(into) : null);
  const homeless = (row: SyncRow) => receiver?.ok === true && receivingService(row.row, receiver.value.services) === undefined;

  function tick(row: SyncRow, on: boolean) {
    setUnticked((current) => {
      const next = new Set(current);
      if (on) next.delete(row.row);
      else next.add(row.row);
      return next;
    });
  }

  async function sync() {
    const typed = picked.flatMap((row) => {
      const value = values[row.row];
      return row.secret && value && !homeless(row) ? [{ row: row.row, value }] : [];
    });
    const command = (sent: Record<RowId, SecretValue>): ConfigCommand => ({
      command: "sync", from: { project: into.project, environment: from }, into,
      rows: picked.map(({ row, fingerprint }) => ({ row, fingerprint })), values: sent,
    });
    // Sealed in its turn in the queue, to the key a fresh read returns.
    const prepare = async () => command(Object.fromEntries((await receivingValues(sealing, typed,
      () => receivingEnvironment(organizationSlug, scope, into), "drop")).map((one) => [one.row, one.value])));
    let written;
    try {
      written = await writer.commit(command({}), [], typed.length ? prepare : undefined);
    } catch {
      // The writer toasted why.
      return;
    }
    if (written.written !== "synced") return;
    if (written.landed.length) toast.success(`Synced ${plural(written.landed.length, "change")} from ${from}`);
    if (!written.clashed.length) return onClose();
    // The write's answers already refreshed the rows: what clashed shows as it is now.
    setClashed(new Set(written.clashed.map((clash) => clash.row)));
  }

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent className="flex max-h-[85dvh] flex-col sm:max-w-xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            Sync from {places.length > 1 ? (
              <Select value={from} disabled={pending} onValueChange={(picked) => {
                if (!picked || picked === from) return;
                startTransition(() => { setFrom(picked); setUnticked(new Set()); setValues({}); setClashed(new Set()); });
              }}>
                <SelectTrigger size="sm" aria-label="Environment to sync from">
                  <SelectValue>{from}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {places.map((place) => <SelectItem key={place} value={place} label={place}>{place}</SelectItem>)}
                  </SelectGroup>
                </SelectContent>
              </Select>
            ) : from}
          </DialogTitle>
          <DialogDescription>
            {!view.ok ? view.refusal.message : rows.length === 0 ? `${name} already matches ${from}.` : `These become ${name}'s changes to deploy.`}
          </DialogDescription>
        </DialogHeader>
        <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto">
          {clashed.size ? <p role="status" className="text-muted-foreground">Some changed since you looked and didn't sync.</p> : null}
          {syncSections(rows).map((section) => (
            <section key={section.node} aria-label={nodeName(section.node)}>
              <h3 className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                {section.kind === "volume" ? <HardDriveIcon className="size-3.5" /> : <PackageIcon className="size-3.5" />}
                {nodeName(section.node)}
              </h3>
              <ul>
                {section.rows.map((row) => {
                  const left = row.requires !== null && !pickedRows.has(row.requires);
                  return (
                    <li key={row.row} className={cn("grid min-h-10 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 border-b last:border-b-0", row.requires !== null && "pl-6")}>
                      <Checkbox id={`sync-${row.row}`} checked={pickedRows.has(row.row)} disabled={left} onCheckedChange={(on) => tick(row, on)} />
                      <label htmlFor={`sync-${row.row}`} className={cn("flex min-w-0 items-center gap-2", !pickedRows.has(row.row) && "opacity-40")}>
                        <span className="ph-no-capture truncate font-mono text-xs" title={row.text}>{row.text}</span>
                        {clashed.has(row.row) ? <Badge variant="warning">Changed since you looked</Badge> : row.change === "new" ? <Badge variant="secondary">New</Badge> : null}
                      </label>
                      {!row.secret || row.into !== null ? <span /> : homeless(row) ? (
                        <span className="text-xs text-muted-foreground">Set it after syncing</span>
                      ) : (
                        <Input type="password" autoComplete="off" aria-label={`${name}'s value of ${row.name?.replace(/^env\./, "") ?? row.text}`}
                          placeholder={`${name}'s value`} value={values[row.row] ?? ""} disabled={!pickedRows.has(row.row)}
                          onChange={(event) => setValues((current) => ({ ...current, [row.row]: event.target.value }))} className="ph-no-capture w-40" />
                      )}
                    </li>
                  );
                })}
              </ul>
            </section>
          ))}
        </div>
        <DialogFooter>
          {rows.length ? <>
            <Button variant="outline" onClick={onClose}>Cancel</Button>
            <Button disabled={picked.length === 0 || pending} onClick={() => void sync()}>
              {pending ? <><Spinner data-icon="inline-start" />Syncing…</> : `Sync ${plural(picked.length, "change")}`}
            </Button>
          </> : <Button variant="outline" onClick={onClose}>Done</Button>}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
