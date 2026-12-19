import type { JsonValue } from "@ployz/sdk";
import type { Operation } from "#/modules/policy/decide";
import { type DestructiveEffect, type OperationVerb } from "#/modules/config-store/store-view-types";

/** An operation as a person says yes to it: what it acts on, its verb and name, and the preview and effects its digest binds. */
export type OperationAsked = {
  /** `<kind>:<key>`, such as `server:<machine id>` or `service:<environment id>/<name>`. */
  subject: string;
  action: Operation;
  verb: OperationVerb;
  name: string;
  preview: JsonValue;
  effects: DestructiveEffect[];
  alwaysAsks?: true;
  /** The `ployz` command a person runs to do it, which an agent's refusal names. */
  ployz?: string;
  /** Writes it loses that no effect names, said to the person asked: a restore's since its copy's last sync. */
  loses?: string;
};

/** The verbs that don't read as their own name: a card's title for each, and how a refusal says what was asked. */
export const OPERATION_WORDS = {
  set: { title: (name: string) => `Change ${name}`, asked: (name: string) => `this change to ${name}` },
  remove_mirror: { title: (name: string) => `Remove the mirror of ${name}`, asked: (name: string) => `removing the mirror of ${name}` },
  rollback: { title: (name: string) => `Roll back ${name}`, asked: (name: string) => `rolling back ${name}` },
  set_cluster_name: { title: (name: string) => `Rename the Cluster to ${name}`, asked: (name: string) => `renaming the Cluster to ${name}` },
  set_ingress_doors: { title: (name: string) => `Switch web traffic ${name}`, asked: (name: string) => `switching web traffic ${name}` },
  set_private_access: { title: (name: string) => `Turn Private Access ${name}`, asked: (name: string) => `turning Private Access ${name}` },
} as const satisfies Partial<Record<OperationVerb, { title: (name: string) => string; asked: (name: string) => string }>>;

export const operationWords = (verb: OperationVerb) => Object.entries(OPERATION_WORDS).find(([key]) => key === verb)?.[1] ?? null;

/** What a proposal's card calls an operation: "Rename the Cluster to acme", or "Forget fra-1". */
export const operationTitle = (verb: OperationVerb, name: string) =>
  operationWords(verb)?.title(name) ?? `${verb.charAt(0).toUpperCase()}${verb.slice(1)} ${name}`;

/** What a refusal calls an operation: "renaming the Cluster to acme", or "this drain of fra-1". */
export const operationAsked = (verb: OperationVerb, name: string) =>
  operationWords(verb)?.asked(name) ?? `this ${verb.replaceAll("_", " ")} of ${name}`;
