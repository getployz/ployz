import { useState } from "react";
import { PlusIcon, XIcon } from "lucide-react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectSeparator, SelectTrigger, SelectValue } from "#/components/ui/select";
import { SettingsRow } from "#/components/settings/settings-section";
import { SettingsField, SettingsGroup } from "#/components/settings/settings-group";
import { type ServicePlacement, type Spread } from "#/modules/service-placement/service-placement";
import { SettingsDisclosure } from "./settings-disclosure";

type Terms = "require" | "prefer" | "avoid";

const TERMS: readonly { key: Terms; label: string }[] = [
  { key: "require", label: "Require" },
  { key: "prefer", label: "Prefer" },
  { key: "avoid", label: "Avoid" },
];

const SPREADS = [{ key: "spread", label: "Spread" }, { key: "one", label: "One per server" }] as const satisfies readonly { key: Spread; label: string }[];
const spreadLabel = (spread: Spread) => SPREADS.find(({ key }) => key === spread)?.label ?? spread;

/** Require, Prefer, Avoid and Spread: the Placement most Services never set. */
export function StorePlacement({ placement, deployed, onChange }: {
  placement: ServicePlacement;
  deployed: ServicePlacement;
  onChange: (placement: ServicePlacement) => void;
}) {
  const configured = placement.require.length + placement.prefer.length + placement.avoid.length > 0 || placement.spread !== "spread";
  return (
    <SettingsDisclosure label="Placement" addLabel="Placement" configured={configured}>
      {(close) => (
        <SettingsGroup label="Placement" hint="Require is strict. Prefer and Avoid give way when nothing else has room." commit="change" control={
          <Button type="button" variant="ghost" size="icon-sm" aria-label="Remove placement"
            onClick={() => (configured ? onChange({ ...placement, require: [], prefer: [], avoid: [], spread: "spread" }) : close())}>
            <XIcon />
          </Button>
        }>
          {TERMS.map(({ key, label }) => (
            <TermsField key={key} label={label} terms={placement[key]} changed={placement[key].join() !== deployed[key].join()}
              onChange={(terms) => onChange({ ...placement, [key]: terms })} />
          ))}
          <SettingsField label="Spread" commit="change" control={
            <Select value={placement.spread} onValueChange={(next) => { if (next === "spread" || next === "one") onChange({ ...placement, spread: next }); }}>
              <SelectTrigger aria-label="Spread" data-changed={placement.spread !== deployed.spread ? true : undefined}>
                <SelectValue>{spreadLabel(placement.spread)}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {SPREADS.map(({ key, label }) => <SelectItem key={key} value={key} label={label}>{label}</SelectItem>)}
                </SelectGroup>
              </SelectContent>
            </Select>
          } />
        </SettingsGroup>
      )}
    </SettingsDisclosure>
  );
}

function TermsField({ label, terms, changed, onChange }: {
  label: string;
  terms: readonly string[];
  changed: boolean;
  onChange: (terms: readonly string[]) => void;
}) {
  const [adding, setAdding] = useState("");
  const add = () => {
    const next = adding.trim();
    if (next && !terms.includes(next)) onChange([...terms, next]);
    setAdding("");
  };
  return (
    <SettingsField label={label} commit="confirm" control={
      <div className="flex items-center gap-2">
        <Input aria-label={`New ${label.toLowerCase()}`} placeholder={label === "Avoid" ? "service=postsell-mysql" : "zone=a"} value={adding}
          data-changed={changed ? true : undefined}
          onChange={(event) => setAdding(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); add(); } }} />
        <Button type="button" variant="outline" onClick={add}><PlusIcon data-icon="inline-start" />Add</Button>
      </div>
    }>
      {terms.length ? (
        <div className="flex flex-wrap gap-2 pb-1">
          {terms.map((term) => (
            <Badge key={term} variant="secondary">
              {term}
              <button type="button" aria-label={`Remove ${term}`} className="-mr-0.5 ml-1 rounded-sm opacity-70 hover:opacity-100"
                onClick={() => onChange(terms.filter((other) => other !== term))}>
                <XIcon className="size-3" />
              </button>
            </Badge>
          ))}
        </div>
      ) : null}
    </SettingsField>
  );
}

/** The Server a new Service's first deploy starts it on. */
export function StoreStartOn({ servers, value, onChange }: {
  servers: readonly string[];
  value: string | null;
  onChange: (server: string | null) => void;
}) {
  return (
    <SettingsRow label="Start on" hint="First deploy only." commit="change" control={
      <Select value={value ?? "auto"} onValueChange={(next) => { if (next !== null) onChange(next === "auto" ? null : next); }}>
        <SelectTrigger aria-label="Start on" data-changed={value !== null ? true : undefined}><SelectValue>{value ?? "Auto"}</SelectValue></SelectTrigger>
        <SelectContent>
          <SelectGroup><SelectItem value="auto" label="Auto">Auto</SelectItem></SelectGroup>
          <SelectSeparator />
          <SelectGroup>
            {servers.map((server) => <SelectItem key={server} value={server} label={server}>{server}</SelectItem>)}
          </SelectGroup>
        </SelectContent>
      </Select>
    } />
  );
}
