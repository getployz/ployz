import { templateTokens } from "@ployz/sdk/config";
import { Schema } from "effect";
import { variableNameFold } from "./variables";
import { type EnvironmentView } from "#/modules/config-store/store-view-types";

/**
 * `${{ }}` references as the client (autocomplete, add form, display) and the server use them, so this must not import
 * anything `server-only`. The Engine's grammar reads them, through `templateTokens`. References name a Service by its
 * name, as the Store shows them.
 *
 *  - `${{ KEY }}`            a variable of the Service the text belongs to
 *  - `${{ name.KEY }}`       the exported `KEY` of Service `name`
 *  - `${{ <deleted name>.KEY }}` a removed Service: the Engine renders `<deleted name>`, `<deleted name#2>` when
 *    removed Services share a name, `<deleted #3f2a9c01>` when no record names it, and `<deleted>` when unknown
 *  - `$${{`                  a literal `${{`
 */

/** One piece of a value: literal text, or a reference (`owner` null is the Service the text belongs to). */
type ValuePart =
  | { kind: "text"; value: string }
  | { kind: "ref"; owner: string | null; key: string };

const SLUG_SRC = "[A-Za-z0-9][A-Za-z0-9_-]*";

type ParseDisplayResult = {
  parts: ValuePart[];
  /** Names `isKnown` rejected; their tokens remain literal text. */
  unresolved: string[];
};

export type CaretToken = {
  /** Index of the opening `${{`. */
  start: number;
  /** Caret index (replacement end). */
  end: number;
  /** The partial key being typed (after an optional `slug.`). */
  query: string;
  /** The owner slug typed before the `.`, or null when none yet. */
  ownerSlug: string | null;
};

export function referencesDeletedOwner(displayValue: string): boolean {
  return templateTokens(displayValue).some((token) => token.kind === "ref" && token.service?.startsWith("<deleted") === true);
}

/** Render parts into the `${{ name.KEY }}` text; a literal `${{` is escaped as `$${{`. */
function partsToDisplay(parts: ValuePart[]): string {
  return parts.map((part) => {
    if (part.kind === "text") return part.value.replaceAll("${{", () => "$${{");
    return `\${{ ${part.owner === null ? "" : `${part.owner}.`}${part.key} }}`;
  }).join("");
}

/** Parse text into parts. A name `isKnown` rejects stays literal text and is reported in `unresolved`. */
export function parseDisplayToParts(
  text: string,
  isKnown: (name: string) => boolean,
): ParseDisplayResult {
  const parts: ValuePart[] = [];
  const unresolved: string[] = [];
  let pending = "";
  let at = 0;
  for (const token of templateTokens(text)) {
    pending += text.slice(at, token.from);
    at = token.to;
    if (token.kind === "escape") {
      pending += "${{";
      continue;
    }
    if (token.service !== null && !isKnown(token.service)) {
      unresolved.push(token.service);
      pending += text.slice(token.from, token.to);
      continue;
    }
    if (pending) parts.push({ kind: "text", value: pending });
    pending = "";
    parts.push({ kind: "ref", owner: token.service, key: token.key });
  }
  pending += text.slice(at);
  if (pending) parts.push({ kind: "text", value: pending });
  return { parts, unresolved };
}

/**
 * If the caret sits inside an unclosed `${{ ... ` token, describe it so the
 * autocomplete can filter and replace it. Returns null otherwise. Multi-line
 * aware (works inside a textarea).
 */
export function caretToken(text: string, caret: number): CaretToken | null {
  const open = text.lastIndexOf("${{", caret);
  if (open === -1) return null;
  if (open >= 1 && text[open - 1] === "$") return null;

  const inner = text.slice(open + 3, caret);
  if (inner.includes("}}")) return null;

  const body = inner.replace(/^\s+/, "");
  const dot = body.indexOf(".");
  let ownerSlug: string | null = null;
  let query: string;
  if (dot === -1) {
    query = body;
  } else {
    ownerSlug = body.slice(0, dot);
    query = body.slice(dot + 1);
    if (!new RegExp(`^${SLUG_SRC}$`).test(ownerSlug)) return null;
  }
  if (query !== "" && !/^[A-Za-z0-9_]*$/.test(query)) return null;

  return { start: open, end: caret, query, ownerSlug };
}

export function buildRefToken(input: {
  ownerSlug: string | null;
  key: string;
}): string {
  return input.ownerSlug
    ? `\${{ ${input.ownerSlug}.${input.key} }}`
    : `\${{ ${input.key} }}`;
}

/**
 * `text`, a variable of Service `owner` as the Store shows it (references by Service name), with each reference to
 * variable `key` of Service `service` switched to `to`; null when it has none.
 */
export function renameReferences(text: string, owner: string, service: string, key: string, to: string): string | null {
  const { parts } = parseDisplayToParts(text, () => true);
  let renamed = false;
  const switched = parts.map((part): ValuePart => {
    if (part.kind !== "ref" || variableNameFold(part.key) !== variableNameFold(key)) return part;
    if ((part.owner ?? owner) !== service) return part;
    renamed = true;
    return { ...part, key: to };
  });
  return renamed ? partsToDisplay(switched) : null;
}

const SERVICE_VARIABLE = /^([^.]+)\.env\.([^.]+)$/u;
const isText = Schema.is(Schema.String);
const EMPTY_REFERRERS: readonly string[] = [];
const referrersBySettings = new WeakMap<EnvironmentView["settings"], (service: string, key: string) => readonly string[]>();

export function variableReferrers(view: EnvironmentView): (service: string, key: string) => readonly string[] {
  const cached = referrersBySettings.get(view.settings);
  if (cached) return cached;
  const referrers = new Map<string, string[]>();
  for (const { path, value } of view.settings) {
    if (!isText(value) || !value.includes("${{")) continue;
    const [, owner, own] = SERVICE_VARIABLE.exec(path) ?? [];
    if (owner === undefined || own === undefined) continue;
    const referenced = new Set<string>();
    for (const token of templateTokens(value)) {
      if (token.kind === "ref") referenced.add(referenceId(token.service ?? owner, token.key));
    }
    for (const id of referenced) {
      const list = referrers.get(id);
      if (list === undefined) referrers.set(id, [`${owner}.${own}`]);
      else list.push(`${owner}.${own}`);
    }
  }
  const lookup = (service: string, key: string): readonly string[] => referrers.get(referenceId(service, key)) ?? EMPTY_REFERRERS;
  referrersBySettings.set(view.settings, lookup);
  return lookup;
}

const referenceId = (service: string, key: string) => `${service}\0${variableNameFold(key)}`;
