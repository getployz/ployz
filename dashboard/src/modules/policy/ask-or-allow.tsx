import type { AskOrAllow } from "@ployz/sdk";
import { SettingsRow } from "#/components/settings/settings-section";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import type { RoleGate } from "#/modules/organization/members.queries";

export const ASK_LABELS = { ask: "Ask first", allow: "Allow" } satisfies Record<AskOrAllow, string>;

export const ASK_CHOICES = ["ask", "allow"] as const satisfies readonly AskOrAllow[];

export function AskOrAllowRow<Choice extends string>({ id, label, hint, value, choices, labels, gate, onChange }: {
  id: string;
  label: string;
  hint: string;
  value: Choice;
  choices: readonly Choice[];
  labels: Readonly<Record<Choice, string>>;
  gate: RoleGate;
  onChange: (next: Choice) => void;
}) {
  return (
    <SettingsRow label={label} hint={gate.reason ?? hint} commit="change" control={(
      <Select value={value} disabled={!gate.allowed} onValueChange={(next) => { if (next && next !== value) onChange(next); }}>
        <SelectTrigger id={id} aria-label={label}>
          <SelectValue>{labels[value]}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectGroup>
            {choices.map((choice) => (
              <SelectItem key={choice} value={choice} label={labels[choice]}>{labels[choice]}</SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
    )} />
  );
}
