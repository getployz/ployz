import type { AskOrAllow } from "@ployz/sdk";
import { SettingsRow } from "#/components/settings/settings-section";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import type { RoleGate } from "#/modules/organization/members.queries";

const LABELS = { ask: "Ask first", allow: "Allow" } satisfies Record<AskOrAllow, string>;

/** A setting's choice: its own answer, or the Organization's. */
export type AskChoice = AskOrAllow | "organization";

/**
 * One Ask first or Allow setting. With `follows`, it can follow the Organization's: a null `value` does, showing
 * `follows.value`, the Organization's answer once it's read.
 */
export function AskOrAllowRow({ id, label, hint, value, follows, gate, onChange }: {
  id: string;
  label: string;
  hint: string;
  value: AskOrAllow | null;
  follows?: { readonly value: AskOrAllow | undefined };
  gate: RoleGate;
  onChange: (next: AskChoice) => void;
}) {
  const current: AskChoice = value ?? "organization";
  const shown = (choice: AskChoice) => choice !== "organization" ? LABELS[choice]
    : follows?.value === undefined ? "Organization default" : `${LABELS[follows.value]} (organization)`;
  const choices: readonly AskChoice[] = follows === undefined ? ["ask", "allow"] : ["organization", "ask", "allow"];
  return (
    <SettingsRow label={label} hint={gate.reason ?? hint} commit="change" control={(
      <Select value={current} disabled={!gate.allowed} onValueChange={(next) => { if (next && next !== current) onChange(next); }}>
        <SelectTrigger id={id} aria-label={label}>
          <SelectValue>{shown(current)}</SelectValue>
        </SelectTrigger>
        <SelectContent>
          <SelectGroup>
            {choices.map((choice) => (
              <SelectItem key={choice} value={choice} label={shown(choice)}>{shown(choice)}</SelectItem>
            ))}
          </SelectGroup>
        </SelectContent>
      </Select>
    )} />
  );
}
