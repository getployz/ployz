import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { toErrorMessage } from "#/lib/error-message";
import type { NamedRegion } from "./server-regions";
import { setRegionNameServerFn } from "./region-names.functions";
import { regionNamesQueryOptions } from "./region-names.queries";

/** The regions the Servers are in, each with the display name Cloud keeps for it, else its key. */
export function useRegionNames(organizationSlug: string, keys: readonly string[] | undefined): NamedRegion[] | undefined {
  const names = useQuery(regionNamesQueryOptions(organizationSlug));
  if (keys === undefined) return undefined;
  return keys.map((key) => ({ key, name: names.data?.find((row) => row.key === key)?.name ?? key }));
}

/** Name each region for Ployz Cloud's pages. Servers place by the key and never read these names. */
export function NameRegions({ organizationSlug, regions }: { organizationSlug: string; regions: readonly NamedRegion[] }) {
  const [open, setOpen] = useState(false);
  const [typed, setTyped] = useState<Record<string, string>>({});
  const queryClient = useQueryClient();
  const save = useMutation({
    mutationFn: async () => {
      for (const region of regions) {
        const name = typed[region.key];
        if (name === undefined || name === region.name) continue;
        await setRegionNameServerFn({ data: { organizationSlug, key: region.key, name } });
      }
    },
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: regionNamesQueryOptions(organizationSlug).queryKey });
      setOpen(false);
    },
  });
  if (regions.length === 0) return null;
  return (
    <>
      <Button variant="outline" onClick={() => { setTyped({}); setOpen(true); }}>Name regions</Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Name regions</DialogTitle>
            <DialogDescription>Names show only in Ployz Cloud. Your servers place services by the region key.</DialogDescription>
          </DialogHeader>
          <form id="region-names" className="flex flex-col gap-3" onSubmit={(event) => { event.preventDefault(); save.mutate(); }}>
            {regions.map((region) => (
              <div key={region.key} className="flex flex-col gap-1">
                <Label htmlFor={`region-${region.key}`}><span className="font-mono">{region.key}</span></Label>
                <Input id={`region-${region.key}`} value={typed[region.key] ?? (region.name === region.key ? "" : region.name)}
                  placeholder={region.key} onChange={(event) => setTyped({ ...typed, [region.key]: event.target.value })} />
              </div>
            ))}
            {save.isError ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(save.error, "The names weren't saved.")}</p> : null}
          </form>
          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>Cancel</Button>
            <Button type="submit" form="region-names" disabled={save.isPending}>Save names</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}
