import type { AskOrAllow } from "@ployz/sdk";
import { SettingsRow } from "#/components/settings/settings-section";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import type { RoleGate } from "#/modules/organization/members.queries";

const LABELS = { ask: "Ask first", allow: "Allow" } satisfies Record<AskOrAllow, string>;

/** One setting that asks a person before an agent acts, or lets the agent go ahead. */
export function AskOrAllowRow({ id, label, hint, value, gate, onChange }: {
  id: string;
  label: string;
  hint: string;
  value: AskOrAllow;
  gate: RoleGate;
  onChange: (next: AskOrAllow) => void;
}) {
  return (
    <SettingsRow label={label} hint={gate.reason ?? hint} commit="change" control={(
      <Select value={value} disabled={!gate.allowed} onValueChange={(next) => { if (next && next !== value) onChange(next); }}>
        <SelectTrigger id={id} aria-label={label}>
          <SelectValue>{LABELS[value]}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectGroup>
            {(["ask", "allow"] as const).map((option) => (
              <SelectItem key={option} value={option} label={LABELS[option]}>{LABELS[option]}</SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
    )} />
  );
}
