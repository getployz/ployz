import type { Write } from "#/modules/config-store/store-write";

/** A variable's value as the panel shows it: plain text, or sealed (never read back). */
export type VariableValue =
  | { type: "plain"; value: string }
  | { type: "sealed"; /** A secret still without a value (it arrived by Sync): deploys skip it until it is set. */ notSet?: boolean };

/** One of a Service's variables, as the variables panel shows and edits it. */
export type VariableRecord = {
  /** Why a reference in it is broken ("redis was removed"): deploys leave it out until it changes. */
  broken?: string;
  /** The next Deploy changes it: the pink trail. */
  changed?: boolean;
  id: string;
  serviceId: string;
  key: string;
  description: string | null;
  exported: boolean;
  value: VariableValue;
};

export type PlainVariableRecord = Omit<VariableRecord, "value"> & { value: Extract<VariableValue, { type: "plain" }> };

/** Where the panel's writes go: each shows at once and persists in the background. */
export type VariableWriter = {
  insert(variable: VariableRecord): Write;
  update(variableId: string, updater: (draft: VariableRecord) => void): Write;
  delete(variableId: string): Write;
};

/** A variable's name, as the Store takes it (the settings catalog's `env` keys). Its case is kept. */
const VARIABLE_KEY = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/u;

/** Names that differ only in case are one variable. */
export const variableNameFold = (key: string) => key.toUpperCase();

/** Why `key`, as typed, can't name a variable; null when it can. */
export function variableKeyError(key: string) {
  if (!VARIABLE_KEY.test(key)) return "Use letters, digits and underscores, not starting with a digit (at most 128).";
  return variableNameFold(key) === "PORT" && key !== "PORT" ? "Use PORT" : null;
}
