import { useState, type ReactNode } from "react";
import { Link, useHydrated } from "@tanstack/react-router";
import { MinusIcon, PlusIcon, XIcon } from "lucide-react";
import type { JsonValue, VolumeListing } from "@ployz/sdk";
import { InfoHint } from "#/components/info-hint";
import { SHARED_VOLUME_WHY } from "#/modules/volume-placement/volume-placement";
import { SettingsRow } from "#/components/settings/settings-section";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectLabel, SelectSeparator, SelectTrigger, SelectValue } from "#/components/ui/select";
import { admits, POOL, REPLICAS_MAX, replicaRows, replicaValue, whereText, type ReplicaRow } from "#/modules/config-store/replica-rows";
import type { Write } from "#/modules/config-store/store-write";
import type { SharedRegion } from "#/modules/config-store/deploy-waits";
import { DEFAULT_REGION, type RegionOption } from "#/modules/machines/server-regions";
import { ENVIRONMENT_RESOURCE_ROUTE_TO } from "#/lib/environment-routes";

/**
 * A Service's replicas as a row per region: how many run where. A bare count is one row in the Environment's region. A Volume that doesn't allow shared writes fixes the count at 1 and leaves the region to
 * pick. A second region is on offer only where the Store takes one: the Service mounts no Volume. A Service that shares a Volume runs only in the Volume's region. Whether a count names its region
 * follows the value as it is now, wherever it was set. Until the page can act on a click, every control shows disabled,
 * so none is lost.
 */
export function StoreReplicasRows({ options, servers, value, deployed, home, capped, oneRegion, sharing, changed, onChange }: {
  options: readonly RegionOption[];
  /** The Servers there are with their labels, which each row's where matches. */
  servers: readonly Server[];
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
}) {
  const live = useHydrated();
  const [rows, hold, commit] = useCommitHold<readonly ReplicaRow[]>(replicaRows(value, home));
  const [filtering, setFiltering] = useState<number | null>(null);
  const save = (next: readonly ReplicaRow[]) => hold(next, onChange(replicaValue(next, home, value, deployed)));
  const update = (index: number, change: Partial<ReplicaRow>) => save(rows.map((row, at) => (at === index ? { ...row, ...change } : row)));
  const placed = servers.map((server) => ({ ...server, region: server.region?.toLowerCase() ?? DEFAULT_REGION }));
  const matching = (row: Omit<ReplicaRow, "count">) => placed.filter((server) => admits(row, server));
  const nameOf = (region: string) => options.find(({ key }) => key === region)?.name ?? region;
  const offered = sharing === null ? options : options.filter(({ key }) => key === sharing.region);
  const wheres: Where[] = offered.flatMap(({ key }) => {
    const pools = [...new Set(placed.flatMap((server) => (server.region === key && server.labels[POOL] !== undefined ? [server.labels[POOL].toLowerCase()] : [])))].sort();
    return [{ region: key }, ...pools.map((pool) => ({ region: key, pool }))];
  });
  const taken = rows.map(whereText);
  const filterable = placed.some(({ labels }) => Object.keys(labels).some((key) => key !== "region" && key !== POOL));
  const unused = wheres.find((where) => matching(where).length > 0 && !taken.includes(whereText(where)));
  const total = rows.reduce((sum, { count }) => sum + count, 0);
  const full = total >= REPLICAS_MAX;
  const canAdd = !oneRegion && !full && unused !== undefined;
  const hint = sharing === null ? capped : (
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
            const where = [nameOf(row.region), ...whereText(row).split(" · ").slice(1)].join(" · ");
            const matched = matching(row).length;
            const filtered = Object.keys(row.labels ?? {}).length > 0 || (row.without?.length ?? 0) > 0;
            return (
              <div key={index} className="flex flex-col items-end gap-1">
                <div className="flex items-center gap-2">
                  <span className={matched === 0 ? "whitespace-nowrap text-sm text-destructive" : "whitespace-nowrap text-sm text-muted-foreground"}>
                    {matched === 1 ? "1 Server" : `${matched} Servers`}
                  </span>
                  <WhereSelect label={`Region of row ${index + 1}`} wheres={wheres} row={row} taken={taken} nameOf={nameOf} matching={matching}
                    changed={changed} disabled={!live || (sharing !== null && row.region === sharing.region && wheres.length < 2)}
                    onChange={(picked) => update(index, { region: picked.region, pool: picked.pool })}
                    onFilter={filterable ? () => setFiltering(index) : null} />
                  <Stepper label={`Replicas in ${where}`} count={row.count} changed={changed}
                    canAdd={!full} disabled={!live || capped !== undefined}
                    onChange={(count) => update(index, { count })} />
                  {rows.length > 1 ? (
                    <Button type="button" variant="ghost" size="icon" aria-label={`Remove ${where}`} disabled={!live}
                      onClick={() => save(rows.filter((_, at) => at !== index))}>
                      <XIcon />
                    </Button>
                  ) : null}
                </div>
                {filtered || filtering === index ? (
                  <LabelFilter label={`Labels of row ${index + 1}`} row={row} changed={changed} disabled={!live}
                    onChange={(labels, without) => {
                      setFiltering(null);
                      update(index, { labels, without });
                    }} />
                ) : null}
              </div>
            );
          })}
          {canAdd ? (
            <Button type="button" variant="outline" size="sm" disabled={!live} onClick={() => save([...rows, { ...unused, count: 1 }])}>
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

type Server = { readonly name: string; readonly region: string | null; readonly labels: Readonly<Record<string, string>> };

/** One place a row can run: a region's Servers outside any pool, or one pool in it. */
type Where = { readonly region: string; readonly pool?: string };

const FILTER = "filter";

/** Where a row runs, grouped by region: `Falkenstein`, `Falkenstein · boat`, each with the Servers it matches. */
function WhereSelect({ label, wheres, row, taken, nameOf, matching, changed, disabled, onChange, onFilter }: {
  label: string;
  wheres: readonly Where[];
  row: ReplicaRow;
  taken: readonly string[];
  nameOf: (region: string) => string;
  matching: (where: Where) => readonly Server[];
  changed: boolean;
  disabled: boolean;
  onChange: (where: Where) => void;
  /** Null when no Server has a label to filter by. */
  onFilter: (() => void) | null;
}) {
  const keyOf = (where: Where) => whereText(where);
  const nameOfWhere = (where: Where) => (where.pool === undefined ? nameOf(where.region) : `${nameOf(where.region)} · ${where.pool}`);
  const current = { region: row.region, ...(row.pool !== undefined && { pool: row.pool }) };
  const listed = wheres;
  const regions = [...new Set(listed.map(({ region }) => region))];
  return (
    <Select disabled={disabled} value={keyOf(current)} onValueChange={(next) => {
      if (next === FILTER) return onFilter?.();
      const picked = listed.find((where) => keyOf(where) === next);
      if (picked !== undefined && keyOf(picked) !== keyOf(current)) onChange(picked);
    }}>
      <SelectTrigger aria-label={label} data-changed={changed ? true : undefined}>
        <SelectValue>{nameOfWhere(current)}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        {regions.map((region) => (
          <SelectGroup key={region}>
            {regions.length > 1 ? <SelectLabel>{nameOf(region)}</SelectLabel> : null}
            {listed.filter((where) => where.region === region).map((where) => {
              const held = matching(where).map(({ name }) => name);
              const own = keyOf(where) === keyOf(current);
              return (
                <SelectItem key={keyOf(where)} value={keyOf(where)} label={nameOfWhere(where)}
                  disabled={!own && (held.length === 0 || taken.includes(keyOf(where)))}>
                  {`${nameOfWhere(where)} · ${held.length > 0 ? held.join(", ") : "no Servers"}`}
                </SelectItem>
              );
            })}
          </SelectGroup>
        ))}
        {onFilter === null ? null : (
          <>
            <SelectSeparator />
            <SelectGroup>
              <SelectItem value={FILTER} label="Filter by label">Filter by label…</SelectItem>
            </SelectGroup>
          </>
        )}
      </SelectContent>
    </Select>
  );
}

/** A row's labels as one line: `disk=nvme` for a label a Server must have, `!spot` for one it must not. */
const filterText = (row: ReplicaRow) =>
  [...Object.entries(row.labels ?? {}).map(([key, value]) => `${key}=${value}`), ...(row.without ?? []).map((key) => `!${key}`)].join(" ");

const LABEL_KEY = /^[A-Za-z0-9_.-]+$/;

/** The labels a line says, or null when a word is neither `key=value` nor `!key`. */
function parseFilter(text: string): { labels: Record<string, string>; without: string[] } | null {
  const labels: Record<string, string> = {};
  const without: string[] = [];
  for (const word of text.split(/[\s,]+/).filter((part) => part !== "")) {
    const absent = word.startsWith("!") ? word.slice(1) : null;
    const [key, value, ...rest] = word.split("=");
    if (absent !== null && LABEL_KEY.test(absent) && absent !== POOL && absent !== "region") without.push(absent);
    else if (absent === null && key !== undefined && LABEL_KEY.test(key) && key !== POOL && key !== "region" && value !== undefined && value !== "" && rest.length === 0) labels[key] = value;
    else return null;
  }
  return { labels, without };
}

function LabelFilter({ label, row, changed, disabled, onChange }: {
  label: string;
  row: ReplicaRow;
  changed: boolean;
  disabled: boolean;
  onChange: (labels: Record<string, string>, without: string[]) => void;
}) {
  const [text, setText] = useState(filterText(row));
  const parsed = parseFilter(text);
  return (
    <div className="flex flex-col items-end gap-1">
      <Input aria-label={label} className="h-8 w-64" placeholder="disk=nvme !spot" value={text} disabled={disabled}
        data-changed={changed ? true : undefined} aria-invalid={parsed === null || undefined} autoFocus={filterText(row) === ""}
        onChange={(event) => setText(event.target.value)}
        onBlur={() => {
          if (parsed !== null && text !== filterText(row)) onChange(parsed.labels, parsed.without);
        }} />
      {parsed === null ? <FieldError>Use key=value, or !key for a label a Server must not have.</FieldError> : null}
    </div>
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

function Stepper({ label, count, canAdd, changed, disabled, onChange }: {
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
