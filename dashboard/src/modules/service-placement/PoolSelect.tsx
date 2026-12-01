import type { ReactNode } from "react";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const GENERAL = "General";

/** A pool to pick, General first: Servers with no pool. */
export function PoolSelect({ pools, value, onChange, label, disabled, changed, footer }: {
  pools: readonly string[];
  /** The pool's name; empty for General. */
  value: string;
  onChange: (pool: string) => void;
  label: string;
  disabled?: boolean;
  changed?: boolean;
  /** Items after the pools, such as New pool… */
  footer?: ReactNode;
}) {
  return (
    <Select disabled={disabled} value={value === "" ? GENERAL : value} onValueChange={(next) => {
      if (next === null) return;
      const pool = next === GENERAL ? "" : next;
      if (pool !== value) onChange(pool);
    }}>
      <SelectTrigger aria-label={label} data-changed={changed ? true : undefined}>
        <SelectValue>{value === "" ? GENERAL : value}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        <SelectGroup>
          <SelectItem value={GENERAL} label={GENERAL}>{GENERAL}</SelectItem>
          {pools.map((pool) => <SelectItem key={pool} value={pool} label={pool}>{pool}</SelectItem>)}
          {footer}
        </SelectGroup>
      </SelectContent>
    </Select>
  );
}
