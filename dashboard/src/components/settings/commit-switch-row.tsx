import type { ReactNode } from "react";
import { SettingsRow } from "#/components/settings/settings-section";
import { type CommitState, useCommitHold } from "#/components/store-write/use-commit-hold";
import { FieldError } from "#/components/ui/field";
import { Switch } from "#/components/ui/switch";
import { showRefusalInline, type Write } from "#/modules/config-store/store-write";

/** A switch that applies on change: it holds the new value while the write lands, and says a refusal under the row, with Retry. */
export function CommitSwitchRow({ id, label, hint, ariaLabel, checked: stored, onCommit }: {
  id?: string;
  label: ReactNode;
  hint?: ReactNode;
  ariaLabel: string;
  checked: boolean;
  onCommit: (next: boolean) => Write;
}) {
  const [checked, hold, commit] = useCommitHold(stored);

  function set(next: boolean) {
    const write = onCommit(next);
    showRefusalInline(write);
    hold(next, write);
  }

  return (
    <SettingsRow label={label} hint={hint} commit="change" control={
      <Switch id={id} aria-label={ariaLabel} checked={checked} pending={commit.phase === "saving"} onCheckedChange={set} />
    }>
      <CommitRefusal commit={commit} onRetry={set} />
    </SettingsRow>
  );
}

/** A refused write's reason under its row, with Retry to send the same value again. */
export function CommitRefusal<T>({ commit, onRetry }: { commit: CommitState<T>; onRetry: (to: T) => void }) {
  if (commit.phase !== "failed") return null;
  return (
    <FieldError className="flex items-center gap-2">
      <span>{commit.reason}</span>
      <button type="button" onClick={() => onRetry(commit.to)} className="shrink-0 font-medium underline underline-offset-2">Retry</button>
    </FieldError>
  );
}
