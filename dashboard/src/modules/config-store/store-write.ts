import { toast } from "sonner";
import { StoreRefused } from "#/lib/refusal";
import { type Change, type ConfigCommand, type ConfigWritten, type EnvironmentRef } from "#/modules/config-store/store-view-types";

/** Edits to one Environment's Settings, applied at once and saved in the background. */
export type StoreEdit = {
  environment: EnvironmentRef;
  /** What the edit shows while it saves: with `prepare`, the redacted changes. */
  changes: Change[];
  /** The changes to send, made in the queue after the edits before it: a Sealed value, sealed afresh. */
  prepare?: () => Promise<Change[]>;
};

export interface Write<T = unknown> extends Promise<T> {}

const shownInline = new WeakSet<Promise<unknown>>();

/** The caller shows `write`'s refusal itself, so it isn't toasted. */
export function showRefusalInline(write: Write) {
  shownInline.add(write);
}

const OFFLINE = "Projects can't be changed from the dashboard yet. Use your Servers directly.";

function refused(): Write<ConfigWritten> {
  const write = Promise.reject(new StoreRefused({ code: "unavailable", message: OFFLINE, details: null }));
  queueMicrotask(() => { if (!shownInline.has(write)) toast.error(OFFLINE); });
  write.catch(() => {});
  return write;
}

/** Every write refuses: Cloud holds no Projects to change. */
export function useStoreWriter(_organizationSlug: string) {
  return {
    edit: (_edit: StoreEdit) => refused(),
    commit: (_command: ConfigCommand, _handles: readonly string[] = [], _prepare?: () => Promise<ConfigCommand>) => refused(),
  };
}
