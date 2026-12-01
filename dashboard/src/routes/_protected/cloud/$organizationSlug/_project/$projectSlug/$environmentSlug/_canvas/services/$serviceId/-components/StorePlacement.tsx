import { useState } from "react";
import { PlusIcon, XIcon } from "lucide-react";
import type { JsonValue } from "@ployz/sdk";
import { InfoHint } from "#/components/info-hint";
import { SettingsField, SettingsGroup } from "#/components/settings/settings-group";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { placementTerms, placementValue, termProblem, type Side, type Terms } from "#/modules/config-store/placement-preferences";
import { SettingsDisclosure } from "./settings-disclosure";

const SIDES: readonly { side: Side; label: string; hint: string; placeholder: string }[] = [
  { side: "prefer", label: "Prefer", hint: "New replicas go to these Servers first.", placeholder: "disk=nvme" },
  { side: "avoid", label: "Avoid", hint: "New replicas stay off these Servers unless no other Server can take them.", placeholder: "service=postgres" },
];

/** Prefer and Avoid: Servers a Service's new replicas go to first, and stay off. */
export function StorePlacement({ value, deployed, onChange }: {
  value: JsonValue | undefined;
  deployed: JsonValue | undefined;
  onChange: (value: JsonValue) => void;
}) {
  const terms = placementTerms(value);
  const was = placementTerms(deployed);
  const configured = terms.prefer.length + terms.avoid.length > 0;
  const label = <span className="inline-flex items-center gap-1">Placement<InfoHint>Soft rules: a deploy never fails or waits because of them.</InfoHint></span>;
  const set = (next: Terms) => onChange(placementValue(next));
  return (
    <SettingsDisclosure label={label} addLabel="Placement" configured={configured}>
      {(close) => (
        <SettingsGroup label={label} commit="change" control={
          <Button type="button" variant="ghost" size="icon-sm" aria-label="Remove placement"
            onClick={() => (configured ? onChange(null) : close())}>
            <XIcon />
          </Button>
        }>
          {SIDES.map(({ side, label: name, hint, placeholder }) => (
            <TermsField key={side} label={name} hint={hint} placeholder={placeholder} terms={terms[side]}
              changed={terms[side].join() !== was[side].join()}
              onChange={(next) => set({ ...terms, [side]: next })} />
          ))}
        </SettingsGroup>
      )}
    </SettingsDisclosure>
  );
}

function TermsField({ label, hint, placeholder, terms, changed, onChange }: {
  label: string;
  hint: string;
  placeholder: string;
  terms: readonly string[];
  changed: boolean;
  onChange: (terms: readonly string[]) => void;
}) {
  const [adding, setAdding] = useState("");
  const next = adding.trim();
  const problem = next === "" ? null : termProblem(next);
  const add = () => {
    if (next === "" || problem !== null) return;
    if (!terms.includes(next)) onChange([...terms, next]);
    setAdding("");
  };
  return (
    <SettingsField label={<span className="inline-flex items-center gap-1">{label}<InfoHint>{hint}</InfoHint></span>} commit="confirm" control={
      <div className="flex items-center gap-2">
        <Input aria-label={`New ${label.toLowerCase()}`} placeholder={placeholder} value={adding} aria-invalid={problem !== null || undefined}
          data-changed={changed ? true : undefined}
          onChange={(event) => setAdding(event.target.value)}
          onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); add(); } }} />
        <Button type="button" variant="outline" disabled={next === "" || problem !== null} onClick={add}><PlusIcon data-icon="inline-start" />Add</Button>
      </div>
    }>
      {problem !== null ? <FieldError>{problem}</FieldError> : null}
      {terms.length > 0 ? (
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
