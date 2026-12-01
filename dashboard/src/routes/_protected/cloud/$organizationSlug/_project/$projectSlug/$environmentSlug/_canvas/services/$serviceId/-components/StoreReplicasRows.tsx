import type { ReactNode } from "react";
import { Link, useHydrated } from "@tanstack/react-router";
import { MinusIcon, PlusIcon, XIcon } from "lucide-react";
import type { JsonValue, VolumeListing } from "@ployz/sdk";
import { InfoHint } from "#/components/info-hint";
import { SHARED_VOLUME_WHY } from "#/modules/volume-placement/volume-placement";
import { SettingsRow } from "#/components/settings/settings-section";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { REPLICAS_MAX, replicaRows, replicaValue, type ReplicaRow } from "#/modules/config-store/replica-rows";
import type { Write } from "#/modules/config-store/store-write";
import type { SharedRegion } from "#/modules/config-store/deploy-waits";
import { RegionSelect } from "#/modules/machines/RegionSelect";
import type { RegionOption } from "#/modules/machines/server-regions";
import { ENVIRONMENT_RESOURCE_ROUTE_TO } from "#/lib/environment-routes";
import { PoolSelect } from "#/modules/service-placement/PoolSelect";
import type { PoolRow } from "#/modules/service-placement/service-placement";

/**
 * A Service's replicas as a row per region: how many run where. A bare count is one row in the Environment's region. A Volume that doesn't allow shared writes fixes the count at 1 and leaves the region to
 * pick. A second region is on offer only where the Store takes one: the Service mounts no Volume. A Service that shares a Volume runs only in the Volume's region. Whether a count names its region
 * follows the value as it is now, wherever it was set. Until the page can act on a click, every control shows disabled,
 * so none is lost.
 */
export function StoreReplicasRows({ options, value, deployed, home, capped, oneRegion, sharing, changed, onChange, pool }: {
  options: readonly RegionOption[];
  /** The `replicas` value as the next Deploy has it. */
  value: JsonValue;
  /** The value the Service last ran with. */
  deployed: JsonValue;
  /** The Environment's region, which a bare count runs in. */
  home: string;
  /** What says why the count is held to 1, when a Volume holds it. */
  capped?: ReactNode;
  /** Whether a Volume the Service mounts keeps it to one region: any Volume does, as the Store rules. */
  oneRegion: boolean;
  /** The region the Volume it shares is in, which is the only one it can run in. */
  sharing: SharedRegion | null;
  changed: boolean;
  onChange: (value: JsonValue) => Write;
  /** The pools there are and the rows that name one, once a Server has a pool. */
  pool?: { names: readonly string[]; rows: readonly PoolRow[]; changed: boolean; onRows: (rows: readonly PoolRow[]) => void };
}) {
  const live = useHydrated();
  const [rows, hold, commit] = useCommitHold<readonly ReplicaRow[]>(replicaRows(value, home));
  const save = (next: readonly ReplicaRow[]) => hold(next, onChange(replicaValue(next, home, value, deployed)));
  const update = (index: number, change: Partial<ReplicaRow>) => save(rows.map((row, at) => (at === index ? { ...row, ...change } : row)));
  const unused = options.find(({ key, servers }) => servers.length > 0 && !rows.some(({ region }) => region === key));
  const pooled = pool !== undefined && pool.names.length > 0 ? pool : null;
  const poolRows = pooled?.rows ?? [];
  const total = rows.reduce((sum, { count }) => sum + count, 0) + poolRows.reduce((sum, { count }) => sum + count, 0);
  const full = total >= REPLICAS_MAX;
  const canAdd = !oneRegion && !full && unused !== undefined;
  const taken = rows.map(({ region }) => region);
  const nameOf = (region: string) => options.find(({ key }) => key === region)?.name ?? region;
  const offered = sharing === null ? options : options.filter(({ key }) => key === sharing.region);
  const toPool = (index: number, name: string) => {
    const row = rows[index];
    if (pooled === null || row === undefined) return;
    save(rows.filter((_, at) => at !== index));
    pooled.onRows([...poolRows, { region: row.region, pool: name, count: row.count }]);
  };
  const updatePool = (index: number, change: Partial<PoolRow>) =>
    pooled?.onRows(poolRows.map((row, at) => (at === index ? { ...row, ...change } : row)));
  const toGeneral = (index: number) => {
    const row = poolRows[index];
    if (pooled === null || row === undefined) return;
    pooled.onRows(poolRows.filter((_, at) => at !== index));
    const same = rows.findIndex(({ region }) => region === row.region);
    save(same < 0 ? [...rows, { region: row.region, count: row.count }] : rows.map((entry, at) => (at === same ? { ...entry, count: entry.count + row.count } : entry)));
  };
  const hint = sharing === null ? capped ?? (pooled === null ? undefined : "General skips pooled Servers.") : (
    <>
      Must run in {nameOf(sharing.region)}. It shares the Volume <strong>{sharing.volume}</strong> with {allOf(sharing.sharers)}
      {sharing.located ? <>, and <strong>{sharing.volume}</strong> is in {nameOf(sharing.region)}.</> : <>, so they have to run in one region.</>}
      {capped === undefined ? null : <> {capped}</>}
    </>
  );
  return (
    <SettingsRow label="Replicas" commit="change" hint={hint}
      control={(
        <div className="flex flex-col items-end gap-2">
          {rows.map((row, index) => {
            const where = nameOf(row.region);
            return (
              <div key={index} className="flex items-center gap-2">
                <RegionSelect label={`Region of row ${index + 1}`} options={offered} value={row.region} taken={taken} changed={changed}
                  disabled={!live || (sharing !== null && row.region === sharing.region)}
                  onChange={(region) => update(index, { region })} />
                {pooled === null ? null : (
                  <PoolSelect label={`Pool of row ${index + 1}`} pools={pooled.names} value="" changed={changed}
                    disabled={!live || rows.length < 2} onChange={(name) => toPool(index, name)} />
                )}
                <Stepper label={`Replicas in ${where}`} count={row.count} changed={changed}
                  canAdd={!full} disabled={!live || capped !== undefined}
                  onChange={(count) => update(index, { count })} />
                {rows.length > 1 ? (
                  <Button type="button" variant="ghost" size="icon" aria-label={`Remove ${where}`} disabled={!live}
                    onClick={() => save(rows.filter((_, at) => at !== index))}>
                    <XIcon />
                  </Button>
                ) : poolRows.length > 0 ? <span aria-hidden="true" className="size-8" /> : null}
              </div>
            );
          })}
          {poolRows.map((row, index) => (
            <div key={`pool-${index}`} className="flex items-center gap-2">
              <RegionSelect label={`Region of ${row.pool} row`} options={offered} value={row.region} changed={pooled?.changed}
                disabled={!live} onChange={(region) => updatePool(index, { region })} />
              <PoolSelect label={`Pool of ${row.pool} row`} pools={pooled?.names ?? []} value={row.pool} changed={pooled?.changed}
                disabled={!live} onChange={(name) => (name === "" ? toGeneral(index) : updatePool(index, { pool: name }))} />
              <Stepper label={`Replicas in ${row.region}@${row.pool}`} count={row.count} changed={pooled?.changed ?? false}
                canAdd={!full} disabled={!live} onChange={(count) => updatePool(index, { count })} />
              <Button type="button" variant="ghost" size="icon" aria-label={`Remove ${row.pool}`} disabled={!live}
                onClick={() => pooled?.onRows(poolRows.filter((_, at) => at !== index))}>
                <XIcon />
              </Button>
            </div>
          ))}
          {pooled !== null && !full && poolRows.length < pooled.names.length ? (
            <Button type="button" variant="outline" size="sm" disabled={!live}
              onClick={() => pooled.onRows([...poolRows, { region: rows[0]?.region ?? home, pool: pooled.names.find((name) => !poolRows.some((row) => row.pool === name)) ?? "", count: 1 }])}>
              <PlusIcon data-icon="inline-start" />
              Add pool
            </Button>
          ) : null}
          {canAdd ? (
            <Button type="button" variant="outline" size="sm" disabled={!live} onClick={() => save([...rows, { region: unused.key, count: 1 }])}>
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

const allOf = (names: readonly string[]) => (names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`);

export function CappedHint({ params, volume }: {
  params: { organizationSlug: string; projectSlug: string; environmentSlug: string };
  volume: VolumeListing;
}) {
  return (
    <>
      Limited to 1 while <strong>{volume.name}</strong> is attached.{" "}
      <span className="inline-flex align-middle"><InfoHint>{SHARED_VOLUME_WHY}</InfoHint></span>{" "}
      <Link className="whitespace-nowrap" to={ENVIRONMENT_RESOURCE_ROUTE_TO} params={{ ...params, resourceId: volume.id }}>Allow shared writes</Link>
    </>
  );
}

export function Stepper({ label, count, canAdd, changed, disabled, onChange }: {
  label: string;
  count: number;
  /** Whether one more would stay within the most a Service runs. */
  canAdd: boolean;
  changed: boolean;
  disabled: boolean;
  onChange: (count: number) => void;
}) {
  return (
    <div role="group" aria-label={label} className="flex items-center gap-1">
      <Button type="button" variant="outline" size="icon" aria-label="One fewer" disabled={disabled || count <= 1} onClick={() => onChange(count - 1)}>
        <MinusIcon />
      </Button>
      <output data-changed={changed || undefined}
        className="flex h-8 min-w-10 items-center justify-center rounded-lg border border-input px-2 text-sm tabular-nums data-[changed=true]:border-changed-border data-[changed=true]:bg-changed-soft">
        {count}
      </output>
      <Button type="button" variant="outline" size="icon" aria-label="One more" disabled={disabled || !canAdd} onClick={() => onChange(count + 1)}>
        <PlusIcon />
      </Button>
    </div>
  );
}
