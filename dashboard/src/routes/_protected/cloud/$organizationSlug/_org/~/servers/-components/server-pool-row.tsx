import { useState } from "react";
import { InfoHint } from "#/components/info-hint";
import { SettingsRow } from "#/components/settings/settings-section";
import { ConfirmableInput } from "#/components/store-write/confirmable-input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectSeparator, SelectTrigger, SelectValue } from "#/components/ui/select";
import { useServerPolicy } from "#/modules/machines/server-policy.hooks";
import type { RoleGate } from "#/modules/organization/members.queries";
import { POOL_LABEL } from "#/modules/runtime/runtime-row-projection";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";

const GENERAL = "general";
const NEW_POOL = "new pool";
const POOL_NAME = /^[a-z0-9][a-z0-9_.-]{0,62}$/;

/** A Server's pool: with none it takes any Service; in a pool, only those whose replicas name it. */
export function ServerPoolRow({ machine, machines, organizationSlug, gate }: {
  machine: RuntimeMachineRecord;
  machines: readonly RuntimeMachineRecord[];
  organizationSlug: string;
  gate: RoleGate;
}) {
  const policy = useServerPolicy(machine, organizationSlug, "pool");
  const [naming, setNaming] = useState(false);
  const [draft, setDraft] = useState("");
  const pools = [...new Set(machines.flatMap(({ labels }) => (labels[POOL_LABEL] === undefined ? [] : [labels[POOL_LABEL].toLowerCase()])))].sort();
  const stop = () => {
    setNaming(false);
    setDraft("");
  };
  const name = draft.trim().toLowerCase();
  const pick = (pool: string | null) => {
    if (pool !== policy.pool) policy.request({ pool });
  };
  return (
    <SettingsRow
      label={<span className="inline-flex items-center gap-1">Pool<InfoHint>A Server in a pool runs only services whose replicas name that pool.</InfoHint></span>}
      hint={policy.poolQueued ? "Queued" : undefined}
      commit={naming ? "confirm" : "change"}
      control={naming ? (
        <ConfirmableInput aria-label="New pool" placeholder="gpu" autoFocus commit="check" value={draft}
          onValueChange={setDraft} isDirty={name !== ""}
          error={name !== "" && !POOL_NAME.test(name) ? "Letters, digits, hyphens, dots and underscores." : null}
          onConfirm={() => {
            if (!POOL_NAME.test(name)) return;
            pick(name);
            stop();
          }}
          onCancel={stop}
          onBlur={() => { if (draft === "") stop(); }} />
      ) : (
        <Select disabled={!gate.allowed} value={policy.pool ?? GENERAL} onValueChange={(next) => {
          if (next === null) return;
          if (next === NEW_POOL) setNaming(true);
          else pick(next === GENERAL ? null : next);
        }}>
          <SelectTrigger aria-label="Pool" title={gate.reason}>
            <SelectValue>{policy.pool ?? "None"}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              <SelectItem value={GENERAL} label="None">None</SelectItem>
              {pools.map((pool) => <SelectItem key={pool} value={pool} label={pool}>{pool}</SelectItem>)}
              <SelectSeparator />
              <SelectItem value={NEW_POOL} label="New pool…">New pool…</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
      )} />
  );
}
