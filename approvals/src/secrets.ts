/** Whose secrets a deploy opens, in the Engine's own findings. It says every one, and this page only words them. */
import type { SignedLine } from "@ployz/sdk";
import type { Detail, FieldLine, Row } from "./rows.ts";
import { Refusal } from "./refusal.ts";
import { plain } from "./text.ts";

type Kind = SignedLine["kind"];
type Line<K extends Kind> = Extract<SignedLine, { kind: K }>;
export type SecretLine = Exclude<SignedLine, { kind: "field" | "removed" }>;

/** Every kind of line and every part of each that this page shows. The compiler asks for a new one; the check below refuses it. */
const KNOWN: { readonly [K in Kind]: Readonly<Record<Exclude<keyof Line<K>, "kind">, true>> } = {
  field: { service: true, field: true, from: true, to: true, from_hosts: true, hosts: true, hidden_host: true },
  removed: { service: true },
  opens: { service: true, owner: true, keys: true },
  reads: { service: true, owner: true, keys: true },
  shares: { service: true, holder: true, keys: true },
  foreign: { service: true, keys: true },
  unlisted: { service: true, shared: true, keys: true },
  saved: { service: true, keys: true },
};
const HIDDEN: Readonly<Record<NonNullable<FieldLine["hidden_host"]>, true>> = { secret: true, replaced: true };

/** @throws {Refusal} when a line says something this page has no words for. */
export function refuseUnknown(lines: readonly SignedLine[]) {
  for (const line of lines) {
    const parts: object | undefined = Object.hasOwn(KNOWN, line.kind) ? KNOWN[line.kind] : undefined;
    const extra = parts === undefined ? line.kind : Object.keys(line).find((part) => part !== "kind" && !Object.hasOwn(parts, part));
    const host = line.kind === "field" && line.hidden_host !== undefined && !Object.hasOwn(HIDDEN, line.hidden_host) ? line.hidden_host : undefined;
    const strange = extra ?? host;
    if (strange !== undefined) {
      throw new Refusal("This page can't show all of this change", [`Its review says “${plain(strange)}”, which this page doesn't know.`], "Deploy it with ployz deploy instead.");
    }
  }
}

const named = (keys: readonly string[]): Detail[] => keys.map((key) => ({ to: plain(key) }));

/** A line about secrets as a row. Only secrets a Service starts with need no check: that's how every new one gets its own. */
export function secretRow(line: SecretLine, sealedAs: readonly Detail[]): Row {
  const check = { weight: "check", name: false, note: null, runsCode: false } as const;
  switch (line.kind) {
    case "opens": return { ...check, what: `Can open ${plain(line.owner)}'s secrets`, details: named(line.keys) };
    case "reads": return { ...check, what: `Reads ${plain(line.owner)}'s secrets`, details: named(line.keys) };
    case "shares": return { ...check, what: `Gets secrets ${plain(line.holder)} also holds`, details: named(line.keys) };
    case "foreign": return { ...check, what: "Can open secrets from another Environment", details: named(line.keys) };
    case "unlisted": return {
      ...check, details: named(line.keys),
      what: line.shared ? "Reads shared secrets none of your Services holds" : "Reads secrets of a Service your Servers don't list",
    };
    case "saved": return {
      ...check, weight: "setting", what: "Starts with saved secrets", details: [...named(line.keys), ...sealedAs],
      note: "None of your Services holds them now.",
    };
  }
}

/** `line` as `ployz deploy` words it. */
export function secretText(line: SecretLine): string {
  const keys = line.keys.join(", ");
  switch (line.kind) {
    case "opens": return `opens ${line.owner}'s secrets: ${keys}`;
    case "reads": return `reads ${line.owner}'s secrets: ${keys}`;
    case "shares": return `opens shared secrets also held by ${line.holder}: ${keys}`;
    case "foreign": return `opens secrets sealed for another Environment${keys === "" ? "" : `: ${keys}`}`;
    case "unlisted": return `reads ${line.shared ? "shared secrets that none of your Servers' Services hold" : "secrets that belong to a Service your Servers don't list"}: ${keys}`;
    case "saved": return `starts with saved secrets sealed under an identity none of your Servers' Services has: ${keys}`;
  }
}
