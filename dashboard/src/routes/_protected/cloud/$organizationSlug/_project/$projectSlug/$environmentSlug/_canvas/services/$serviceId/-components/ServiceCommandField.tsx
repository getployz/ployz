import { useState, type ReactNode } from "react";
import { SettingsRow } from "#/components/settings/settings-section";
import { SettingsField } from "#/components/settings/settings-group";
import { ConfirmableInput } from "#/components/store-write/confirmable-input";
import { useCommitHold } from "#/components/store-write/use-commit-hold";
import type { Write } from "#/modules/config-store/store-write";
import { withFileMark } from "#/components/settings/file-mark";
import { CommandPrefix, type CommandMode } from "./CommandPrefix";

/**
 * An optional command: an input with a placeholder, blank while unset. Enter or leaving the field saves it (blank
 * unsets it); Escape puts back what's saved. A staged change shows pink, titled with what's deployed.
 */
export function ServiceCommandField({ label, groupLabel, description, placeholder, value: stored, baselineValue, fileMark, isChanged, mode, modeChanged, validate, onCommit, children }: {
  label: string;
  groupLabel?: string;
  description?: string;
  placeholder: string;
  value: string | null;
  baselineValue?: string;
  fileMark?: string;
  isChanged: boolean;
  mode?: CommandMode;
  modeChanged?: boolean;
  validate: (raw: string) => string | null;
  onCommit: (value: string | null) => Write;
  children?: (text: string) => ReactNode;
}) {
  const [value, hold] = useCommitHold(stored);
  // The draft follows `value` until edited.
  const [draft, setDraft] = useState<{ source: string | null; text: string; error: string | null }>({ source: value, text: value ?? "", error: null });
  const current = draft.source === value ? draft : { source: value, text: value ?? "", error: null };
  const isDirty = current.text !== (value ?? "");

  function confirm() {
    const next = current.text.trim() || null;
    const error = next === null ? null : validate(next);
    if (error) return setDraft({ ...current, error });
    hold(next, onCommit(next));
    setDraft({ source: next, text: next ?? "", error: null });
  }

  const control = (
      <ConfirmableInput aria-label={label} aria-invalid={current.error ? true : undefined} error={current.error}
        isChanged={isChanged} isDirty={isDirty} placeholder={placeholder}
        startAddon={mode && (current.text !== "" || !mode.on) ? <CommandPrefix field={label} mode={mode} changed={modeChanged} /> : undefined}
        title={isChanged && baselineValue !== undefined ? `Deployed: ${baselineValue || "none"}` : undefined}
        value={current.text} onValueChange={(next) => setDraft({ ...current, text: next, error: null })}
        onCancel={() => setDraft({ source: value, text: value ?? "", error: null })} onConfirm={confirm} />
  );
  return groupLabel
    ? <SettingsField label={withFileMark(groupLabel, fileMark)} commit="confirm" control={control}>{children?.(current.text)}</SettingsField>
    : <SettingsRow label={withFileMark(label, fileMark)} hint={description} commit="confirm" control={control}>{children?.(current.text)}</SettingsRow>;
}
