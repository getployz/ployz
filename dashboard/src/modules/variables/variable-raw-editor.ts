import { Data, Result } from "effect";
import { parseEnvFile } from "@ployz/sdk/config";
import { asRecord, asString } from "#/lib/json";
import { variableNameFold, type VariableRecord } from "./variables";

const VARIABLE_KEY_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;
const SAFE_UNQUOTED_RE = /^[A-Za-z0-9_./:@-]*$/;

export type ParsedEntry = { key: string; value: string };

export class RawEditorParseError extends Data.TaggedError("RawEditorParseError")<{
  message: string;
}> {
  constructor(message: string) {
    super({ message });
  }
}

function quoteEnvValue(value: string): string {
  if (SAFE_UNQUOTED_RE.test(value) && value !== "") {
    return value;
  }
  const escaped = value
    .replaceAll("\\", "\\\\")
    .replaceAll('"', '\\"')
    .replaceAll("\n", "\\n")
    .replaceAll("\r", "\\r")
    .replaceAll("\t", "\\t");
  return `"${escaped}"`;
}

function variableToEntry(variable: VariableRecord): ParsedEntry | null {
  if (variable.value.type !== "plain") {
    return null;
  }

  return {
    key: variable.key,
    value: variable.value.value,
  };
}

function variablesToEntries(variables: VariableRecord[]) {
  return variables.flatMap((variable) => {
    const entry = variableToEntry(variable);
    return entry ? [entry] : [];
  });
}

function isPlainVariable(
  variable: VariableRecord,
): variable is VariableRecord & { value: { type: "plain"; value: string } } {
  return variable.value.type === "plain";
}

export function serializeEntriesToEnv(entries: ParsedEntry[]): string {
  return entries
    .map((entry) => `${entry.key}=${quoteEnvValue(entry.value)}`)
    .join("\n");
}

export function serializeEntriesToJson(entries: ParsedEntry[]): string {
  const out: Record<string, string> = {};
  for (const entry of entries) {
    out[entry.key] = entry.value;
  }
  return JSON.stringify(out, null, 2);
}

export function serializeVariablesToEnv(variables: VariableRecord[]): string {
  return serializeEntriesToEnv(variablesToEntries(variables));
}

export function serializeVariablesToJson(variables: VariableRecord[]): string {
  return serializeEntriesToJson(variablesToEntries(variables));
}

export function getSealedVariableCollisionMessage(key: string) {
  return `You already have a sealed variable named ${key}. Please rename the variable or delete the sealed variable.`;
}

export function findSealedVariableNameCollisions(
  parsed: ParsedEntry[],
  sealedVariables: VariableRecord[],
): string[] {
  const sealedKeys = new Map(
    sealedVariables.flatMap((variable) =>
      variable.value.type === "sealed" ? [[variableNameFold(variable.key), variable.key] as const] : [],
    ),
  );
  const seen = new Set<string>();
  const collisions: string[] = [];

  for (const entry of parsed) {
    const sealedKey = sealedKeys.get(variableNameFold(entry.key));
    if (sealedKey === undefined || seen.has(sealedKey)) continue;
    seen.add(sealedKey);
    collisions.push(sealedKey);
  }

  return collisions;
}

/**
 * Core's one `.env` reader (`ployz set --from-env-file` uses it too), keys as typed. A bad line fails the whole text,
 * naming it by number.
 */
function envEntries(text: string): Result.Result<ParsedEntry[], RawEditorParseError> {
  try {
    return Result.succeed(parseEnvFile(text).map(({ key, value }) => ({ key, value })));
  } catch (cause) {
    const message = cause instanceof Error ? cause.message.replace(/^env: /, "") : "Couldn't read the text.";
    return Result.fail(new RawEditorParseError(`${message}.`));
  }
}

export function parseEnv(
  text: string,
): Result.Result<ParsedEntry[], RawEditorParseError> {
  const parsed = envEntries(text);
  if (Result.isFailure(parsed)) return parsed;
  // Last value wins while retaining the key's original position; `foo` and `FOO` are one variable.
  const entries = new Map<string, ParsedEntry>();
  for (const entry of parsed.success) entries.set(variableNameFold(entry.key), entry);
  return Result.succeed([...entries.values()]);
}

export function parseJson(
  text: string,
): Result.Result<ParsedEntry[], RawEditorParseError> {
  try {
    const trimmed = text.trim();
    if (trimmed === "") return Result.succeed([]);
    let parsed: ReturnType<typeof JSON.parse>;
    try {
      parsed = JSON.parse(trimmed);
    } catch (cause) {
      // The parser's message quotes the text, which may hold a secret: keep only where it stopped, from V8's
      // closing "(line L column C)", which follows any quote.
      const at = cause instanceof Error ? /\(line (\d+) column (\d+)\)$/.exec(cause.message) : null;
      throw new RawEditorParseError(at ? `Invalid JSON at line ${at[1]}, column ${at[2]}.` : "Invalid JSON.");
    }
    const data = asRecord(parsed);
    if (data === null) {
      throw new RawEditorParseError(
        "Expected a JSON object of key/value pairs.",
      );
    }

    const entries: ParsedEntry[] = [];
    const indexByKey = new Map<string, number>();
    for (const [key, value] of Object.entries(data)) {
      if (!VARIABLE_KEY_RE.test(key)) {
        throw new RawEditorParseError(
          `"${key}" is not a valid variable key. Use letters, numbers, and underscores; start with a letter or underscore.`,
        );
      }
      const text = asString(value);
      if (text === null) {
        throw new RawEditorParseError(`"${key}" must be a string.`);
      }
      // "foo" and "FOO" are one variable. Last value wins, mirroring the ENV path; findDuplicateJsonKeys notes it.
      const existingIndex = indexByKey.get(variableNameFold(key));
      if (existingIndex === undefined) {
        indexByKey.set(variableNameFold(key), entries.length);
        entries.push({ key, value: text });
      } else {
        entries[existingIndex] = { key, value: text };
      }
    }
    return Result.succeed(entries);
  } catch (cause) {
    if (cause instanceof RawEditorParseError) return Result.fail(cause);
    throw cause;
  }
}

/**
 * Keys that appear more than once in ENV text, in any case, as last typed: the spelling parsing keeps. Used to surface a
 * non-blocking "merged duplicate keys" notice; parsing keeps the last value.
 * Reads like parseEnv but never fails — it ignores invalid lines
 * so the notice stays quiet while the user is mid-edit.
 */
export function findDuplicateEnvKeys(text: string): string[] {
  // Mid-edit the text often has a bad line; the notice then reads line by line and skips the bad ones.
  const whole = envEntries(text);
  const entries = Result.isSuccess(whole) ? whole.success
    : text.split(/\r?\n/).flatMap((line) => { const one = envEntries(line); return Result.isSuccess(one) ? one.success : []; });
  return duplicates(entries.map(({ key }) => key));
}

function duplicates(keys: readonly string[]): string[] {
  const counts = new Map<string, { key: string; n: number }>();
  for (const key of keys) {
    const seen = counts.get(variableNameFold(key));
    counts.set(variableNameFold(key), { key, n: (seen?.n ?? 0) + 1 });
  }
  return [...counts.values()].flatMap(({ key, n }) => (n > 1 ? [key] : []));
}

/**
 * Keys that differ only in case in JSON text (e.g. "foo" and "FOO").
 * JSON.parse already collapses exact-duplicate keys, so only case collisions
 * are observable here. Returns [] for invalid/non-object JSON.
 */
export function findDuplicateJsonKeys(text: string): string[] {
  const trimmed = text.trim();
  if (trimmed === "") return [];
  let parsed: ReturnType<typeof JSON.parse>;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return [];
  }
  const data = asRecord(parsed);
  if (data === null) {
    return [];
  }
  return duplicates(Object.keys(data));
}

export type RawEditorDiff = {
  /** With `sealed`, the raw editor ticked it Sealed. */
  creates: { key: string; value: string; sealed?: boolean }[];
  updates: { variableId: string; key: string; value: string; sealed?: boolean }[];
  deletes: string[];
};

export function diffVariables(
  parsed: ParsedEntry[],
  current: VariableRecord[],
  /** Keys ticked Sealed: each line goes Sealed, as a create or an update, even when its value is unchanged. */
  sealed: ReadonlySet<string> = new Set(),
): RawEditorDiff {
  const editableCurrent = current.filter(isPlainVariable);
  const currentByKey = new Map(editableCurrent.map((v) => [variableNameFold(v.key), v]));
  const parsedKeys = new Set(parsed.map((p) => variableNameFold(p.key)));

  const creates: RawEditorDiff["creates"] = [];
  const updates: RawEditorDiff["updates"] = [];

  for (const entry of parsed) {
    const existing = currentByKey.get(variableNameFold(entry.key));
    const seal = sealed.has(entry.key) ? { sealed: true } : {};
    if (!existing) {
      creates.push({ key: entry.key, value: entry.value, ...seal });
      continue;
    }
    if (existing.value.value === entry.value && !sealed.has(entry.key)) continue;
    updates.push({
      variableId: existing.id,
      key: existing.key,
      value: entry.value,
      ...seal,
    });
  }

  const deletes = editableCurrent.flatMap((variable) =>
    parsedKeys.has(variableNameFold(variable.key)) ? [] : [variable.id],
  );

  return { creates, updates, deletes };
}
