import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import type { RegionOption } from "#/modules/machines/server-regions";

/** A choice as its line reads: `Falkenstein · server-1, server-2`, and `Sydney · no Servers` for a region nothing can run in. */
function lineOf({ name, servers }: RegionOption) {
  return `${name} · ${servers.length > 0 ? servers.join(", ") : "no Servers"}`;
}

/** A choice of one of the regions there are, each with its Servers. A region with no Servers and a `taken` one are listed but can't be picked. */
export function RegionSelect({ options, value, onChange, label, taken = [], disabled, changed }: {
  options: readonly RegionOption[];
  /** The chosen region's key. */
  value: string;
  onChange: (key: string) => void;
  label: string;
  taken?: readonly string[];
  disabled?: boolean;
  changed?: boolean;
}) {
  const shown = options.find((option) => option.key === value);
  return (
    <Select disabled={disabled || options.length === 0} value={value} onValueChange={(next) => {
      const picked = options.find((option) => option.key === next);
      if (picked !== undefined && picked.key !== value) onChange(picked.key);
    }}>
      <SelectTrigger aria-label={label} data-changed={changed ? true : undefined}>
        <SelectValue>{shown?.name ?? value}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        <SelectGroup>
          {options.map((option) => (
            <SelectItem key={option.key} value={option.key} label={option.name}
              disabled={option.key !== value && (option.servers.length === 0 || taken.includes(option.key))}>
              {lineOf(option)}
            </SelectItem>
          ))}
        </SelectGroup>
      </SelectContent>
    </Select>
  );
}
