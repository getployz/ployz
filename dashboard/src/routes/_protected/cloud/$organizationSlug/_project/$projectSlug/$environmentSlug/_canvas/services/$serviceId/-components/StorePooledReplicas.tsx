import type { ReactNode } from "react";
import { useHydrated } from "@tanstack/react-router";
import { PlusIcon, XIcon } from "lucide-react";
import type { JsonValue } from "@ployz/sdk";
import { SettingsRow } from "#/components/settings/settings-section";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectTrigger, SelectValue } from "#/components/ui/select";
import { REPLICAS_MAX, replicaRows, replicaValue, type ReplicaRow } from "#/modules/config-store/replica-rows";
import type { Write } from "#/modules/config-store/store-write";
import { HintLabel } from "#/modules/service-placement/HintLabel";
import type { PoolRow, ServicePlacement } from "#/modules/service-placement/service-placement";
import { Stepper } from "./StoreReplicasRows";

/** One place a row can run: a region's General Servers, or one pool in it. */
export type Where = { readonly region: string; readonly regionName: string; readonly pool: string; readonly servers: readonly string[] };

type Row = { readonly region: string; readonly pool: string; readonly count: number };

const keyOf = ({ region, pool }: { region: string; pool: string }) => (pool === "" ? region : `${region}@${pool}`);
const nameOf = (where: Where | undefined, row: { region: string; pool: string }) => (row.pool === "" ? where?.regionName ?? row.region : `${where?.regionName ?? row.region} · ${row.pool}`);

/**
 * Replicas once a Server has a pool: each row is one place, a region or a pool in it, and a count. Rows on General
 * Servers stay the Store's `replicas`; pooled rows are the browser preview's.
 */
export function StorePooledReplicas({ wheres, value, deployed, home, capped, changed, onChange, placement, poolChanged, onPlacement }: {
  wheres: readonly Where[];
  value: JsonValue;
  deployed: JsonValue;
  home: string;
  capped?: ReactNode;
  changed: boolean;
  onChange: (value: JsonValue) => Write;
  placement: ServicePlacement;
  poolChanged: boolean;
  onPlacement: (placement: ServicePlacement) => void;
}) {
  const live = useHydrated();
  const [general, hold, commit] = useCommitHold<readonly ReplicaRow[]>(replicaRows(value, home));
  const rows: Row[] = [...(placement.noGeneral ? [] : general.map((row) => ({ ...row, pool: "" }))), ...placement.pooled];
  const apply = (next: readonly Row[]) => {
    const store = next.filter(({ pool }) => pool === "").map(({ region, count }) => ({ region, count }));
    const pooled: PoolRow[] = next.filter(({ pool }) => pool !== "");
    if (store.length > 0 && JSON.stringify(store) !== JSON.stringify(general)) hold(store, onChange(replicaValue(store, home, value, deployed)));
    onPlacement({ ...placement, pooled, noGeneral: store.length === 0 });
  };
  const total = rows.reduce((sum, { count }) => sum + count, 0);
  const full = total >= REPLICAS_MAX;
  const taken = rows.map(keyOf);
  const unused = wheres.find((where) => where.servers.length > 0 && !taken.includes(keyOf(where)));
  const shown = wheres.filter((where) => where.servers.length > 0 || taken.includes(keyOf(where)));
  const regions = [...new Set(shown.map(({ region }) => region))];
  return (
    <SettingsRow label={<HintLabel label="Replicas" hint="A pooled Server only runs rows that name its pool." />} commit="change" hint={capped}
      control={(
        <div className="flex flex-col items-end gap-2">
          {rows.map((row, index) => {
            const where = wheres.find((entry) => keyOf(entry) === keyOf(row));
            const label = nameOf(where, row);
            const rowChanged = row.pool === "" ? changed : poolChanged;
            return (
              <div key={keyOf(row)} className="flex items-center gap-2">
                <Select disabled={!live} value={keyOf(row)} onValueChange={(next) => {
                  const picked = wheres.find((entry) => keyOf(entry) === next);
                  if (picked !== undefined) apply(rows.map((entry, at) => (at === index ? { ...entry, region: picked.region, pool: picked.pool } : entry)));
                }}>
                  <SelectTrigger aria-label={`Where row ${index + 1} runs`} data-changed={rowChanged ? true : undefined}>
                    <SelectValue>{label}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {regions.map((region) => (
                      <SelectGroup key={region}>
                        {regions.length > 1 ? <SelectLabel>{shown.find((entry) => entry.region === region)?.regionName ?? region}</SelectLabel> : null}
                        {shown.filter((entry) => entry.region === region).map((entry) => {
                          const line = nameOf(entry, entry);
                          return (
                            <SelectItem key={keyOf(entry)} value={keyOf(entry)} label={line}
                              disabled={keyOf(entry) !== keyOf(row) && (entry.servers.length === 0 || taken.includes(keyOf(entry)))}>
                              {line}
                            </SelectItem>
                          );
                        })}
                      </SelectGroup>
                    ))}
                  </SelectContent>
                </Select>
                <Stepper label={`Replicas in ${label}`} count={row.count} changed={rowChanged}
                  canAdd={!full} disabled={!live || (capped !== undefined && row.pool === "")}
                  onChange={(count) => apply(rows.map((entry, at) => (at === index ? { ...entry, count } : entry)))} />
                {rows.length > 1 ? (
                  <Button type="button" variant="ghost" size="icon" aria-label={`Remove ${label}`} disabled={!live}
                    onClick={() => apply(rows.filter((_, at) => at !== index))}>
                    <XIcon />
                  </Button>
                ) : null}
              </div>
            );
          })}
          {!full && unused !== undefined ? (
            <Button type="button" variant="outline" size="sm" disabled={!live}
              onClick={() => apply([...rows, { region: unused.region, pool: unused.pool, count: 1 }])}>
              <PlusIcon data-icon="inline-start" />
              Add region
            </Button>
          ) : null}
        </div>
      )}>
      {commit.phase === "failed" ? <FieldError>{commit.reason}</FieldError> : null}
    </SettingsRow>
  );
}
