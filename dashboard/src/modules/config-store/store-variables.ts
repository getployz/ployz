import { Schema } from "effect";
import type { RowId } from "@ployz/sdk";
import { getManagedServiceExports } from "#/modules/variables/managed-service-exports";
import type { ReferenceTarget } from "#/modules/variables/variable-autocomplete";
import { variableNameFold, type VariableRecord, type VariableWriter } from "#/modules/variables/variables";
import type { SealItem, Sealing } from "#/modules/sealing/use-sealing";
import { SealError } from "#/modules/sealing/seal-error";
import { serviceSettingRows } from "./store-services";
import type { useStoreWriter } from "./store-write";
import { envPath, envSetting } from "./setting-paths";
import { type Change, type DomainRow, type EnvironmentRef, type EnvironmentView, type SecretValue, type ServiceListing, type SettingRow } from "#/modules/config-store/store-view-types";

const VARIABLE = /^env\.([^.]+)$/u;
const isText = Schema.is(Schema.String);
const isValueless = Schema.is(Schema.Struct({ secret: Schema.Literal(false) }));

/**
 * One Service's variables from its Setting rows (`serviceSettingRows`), sorted by key. A secret reads as
 * `{"secret": true}`, or `{"secret": false}` until it has a value, and shows sealed; an unset one (null, pending
 * removal) is gone.
 */
export function serviceVariables(rows: ReadonlyMap<string, SettingRow>, serviceId: string,
  /** What the next Deploy changes, by Setting (`env.KEY`): those rows are pink. */
  changes: ReadonlyMap<string, unknown> = new Map(),
  /** Why each variable with a broken reference is broken, by key (`brokenVariables`). */
  broken: ReadonlyMap<string, string> = new Map()): VariableRecord[] {
  return [...rows].flatMap(([name, row]) => {
    const key = VARIABLE.exec(name)?.[1];
    if (key === undefined || row.value === null) return [];
    const { value } = row;
    return [{
      id: key, serviceId, key, description: null,
      exported: rows.get(`${name}.exported`)?.value === true,
      value: isText(value) ? { type: "plain" as const, value } : { type: "sealed" as const, notSet: isValueless(value) },
      changed: changes.has(name) || changes.has(`${name}.exported`),
      broken: broken.get(key),
    }];
  }).sort((a, b) => a.key.localeCompare(b.key));
}

/** What a Sealed value shows while it saves: a secret with a value, never the value. It never reaches the Store. */
const SEALING = { secret: { sealing: true } };

/** A change, or a Sealed value of variable `key` that `useSealing`'s `prepare` turns into one in the edit's turn. */
type VariableWrite = Change | { readonly key: string; readonly sealed: string };

const UNPLACED = "Set this value after merging.";

const leavesValueless = Schema.is(Schema.Struct({ after: Schema.Struct({ secret: Schema.Literal(false) }) }));

/**
 * The keys of a Service's secrets without a value that no staged value change sets: deploys skip them until they
 * are set. Staging only `.exported` sets nothing, and neither does History bringing one back Not set.
 */
export function notSetVariables(rows: ReadonlyMap<string, SettingRow>, changes: ReadonlyMap<string, unknown>) {
  const missing: string[] = [];
  for (const [name, row] of rows) {
    if (!isValueless(row.value)) continue;
    const key = VARIABLE.exec(name)?.[1];
    if (key === undefined) continue;
    const change = changes.get(envSetting(key));
    if (change === undefined || leavesValueless(change)) missing.push(key);
  }
  return missing.length > 1 ? missing.sort((a, b) => a.localeCompare(b)) : missing;
}

/**
 * The variables panel's writer over the Store: each write is one optimistic edit of `SERVICE.env.KEY` (and its
 * `.exported`), the one place those paths are spelled.
 */
export function storeVariableWriter(
  writer: ReturnType<typeof useStoreWriter>, environment: EnvironmentRef, service: string, variables: readonly VariableRecord[],
  /** How a Sealed value is sent, and the ids it is sealed for: this Environment's and this Service's own. */
  sealing: { readonly prepare: Sealing["prepare"]; readonly target: SealItem["target"] },
) {
  const spelled = (key: string) => variables.find((variable) => variableNameFold(variable.key) === variableNameFold(key))?.key ?? key;
  const path = (key: string) => envPath(service, spelled(key));
  const edit = (...changes: Change[]) => writer.edit({ environment, changes });
  const secret = (key: string, value: SecretValue | typeof SEALING.secret): Change => ({ op: "set", path: path(key), value: { secret: value } });
  /** One edit; its Sealed values show as `SEALING` and are prepared together, all or none. */
  const write = (writes: readonly VariableWrite[]) => {
    const sealed = writes.flatMap((one) => "op" in one ? [] : [{ key: spelled(one.key), value: one.sealed, target: sealing.target }]);
    if (sealed.length === 0) return edit(...writes.flatMap((one) => "op" in one ? [one] : []));
    return writer.edit({
      environment,
      changes: writes.map((one) => "op" in one ? one : secret(one.key, SEALING.secret)),
      prepare: async () => {
        const values = (await sealing.prepare(sealed)).values();
        return writes.map((one) => {
          if ("op" in one) return one;
          const { done, value } = values.next();
          if (done) throw new Error("Sealed values went unprepared.");
          return secret(one.key, value);
        });
      },
    });
  };
  // A variable is two rows, its value and whether it's exported; the dashboard sets each by its own path.
  const rows = (variable: VariableRecord): Change[] => [
    { op: "set", path: path(variable.key), value: variable.value.type === "plain" ? variable.value.value : { secret: true } },
    { op: "set", path: `${path(variable.key)}.exported`, value: variable.exported },
  ];
  const panel: VariableWriter = {
    insert: (variable) => edit(...rows(variable)),
    update(key, updater) {
      const variable = structuredClone(variables.find((candidate) => candidate.key === key));
      if (!variable) throw new Error("Variable is not loaded.");
      updater(variable);
      return edit(...rows(variable));
    },
    delete: (key) => edit({ op: "unset", path: path(key) }),
  };
  return {
    ...panel,
    create: (key: string, value: string, sealed: boolean, exported: boolean) => write([
      sealed ? { key, sealed: value } : { op: "set", path: path(key), value },
      { op: "set", path: `${path(key)}.exported`, value: exported },
    ]),
    /**
     * Renames it, value, seal and export alike; the Store refuses a name in use. With `updateReferences`, the variables
     * that reference it switch to the new name; without, the Store refuses a referenced variable.
     */
    rename: (key: string, to: string, updateReferences = false) => {
      const change: Change = { op: "rename", path: path(key), to };
      // An older Store refuses the field, so it goes only with references to update.
      if (updateReferences) change.update_references = true;
      return edit(change);
    },
    /** Seals a plain variable's value, or sets a Not set one's. */
    seal: (key: string, value: string) => write([{ key, sealed: value }]),
    export: (key: string, exported: boolean) => edit({ op: "set", path: `${path(key)}.exported`, value: exported }),
    /** The raw editor's changes: sets, the new ones it marks Sealed sealed, and removals in one edit. */
    replace: (sets: readonly { key: string; value: string; sealed?: boolean }[], removed: readonly string[]) => write([
      ...sets.map(({ key, value, sealed }): VariableWrite => sealed ? { key, sealed: value } : { op: "set", path: path(key), value }),
      ...removed.map((key): Change => ({ op: "unset", path: path(key) })),
    ]),
  };
}

type PublicDomainRow = Pick<DomainRow, "service" | "kind" | "hostname">;
const EMPTY_DOMAINS: readonly PublicDomainRow[] = [];
const primaryDomainsCache = new WeakMap<readonly PublicDomainRow[], Map<string, string | null>>();

function primaryPublicDomains(domains: readonly PublicDomainRow[]): Map<string, string | null> {
  const cached = primaryDomainsCache.get(domains);
  if (cached) return cached;
  const custom = new Set<string>();
  const primary = new Map<string, string | null>();
  for (const domain of domains) {
    if (domain.kind === "custom") {
      if (!custom.has(domain.service)) {
        custom.add(domain.service);
        primary.set(domain.service, domain.hostname);
      }
    } else if (domain.kind === "generated" && !custom.has(domain.service) && !primary.has(domain.service) && domain.hostname) {
      primary.set(domain.service, domain.hostname);
    }
  }
  primaryDomainsCache.set(domains, primary);
  return primary;
}

/** Primary public hostname for a Service: first custom domain, else first generated domain with a hostname. */
export function primaryPublicDomain(serviceName: string, domains: readonly PublicDomainRow[] = EMPTY_DOMAINS): string | null {
  if (domains.length === 0) return null;
  return primaryPublicDomains(domains).get(serviceName) ?? null;
}

/** Default built-in reference values; authored variables take precedence. */
export function storeManagedExports(
  service: ServiceListing,
  environment: EnvironmentView["environment"],
  domains: readonly PublicDomainRow[] = EMPTY_DOMAINS,
) {
  return getManagedServiceExports({
    id: service.id,
    privateDns: service.private_dns,
    environmentId: environment.id,
    environmentSlug: environment.name,
    publicDomain: primaryPublicDomain(service.name, domains),
  });
}

type ReferenceTargetsIndex = {
  readonly byServiceId: ReadonlyMap<string, { readonly selfTargets: readonly ReferenceTarget[]; readonly otherStart: number; readonly otherEnd: number }>;
  readonly allOtherTargets: readonly ReferenceTarget[];
};

const referenceTargetsCache = new WeakMap<
  EnvironmentView,
  WeakMap<readonly ServiceListing[], WeakMap<readonly PublicDomainRow[], ReferenceTargetsIndex>>
>();

function indexReferenceTargets(
  view: EnvironmentView,
  services: readonly ServiceListing[],
  domains: readonly PublicDomainRow[],
): ReferenceTargetsIndex {
  const domainKey = domains.length === 0 ? EMPTY_DOMAINS : domains;
  let byServices = referenceTargetsCache.get(view);
  let byDomains = byServices?.get(services);
  const cached = byDomains?.get(domainKey);
  if (cached) return cached;

  const byServiceId = new Map<string, { readonly selfTargets: readonly ReferenceTarget[]; readonly otherStart: number; readonly otherEnd: number }>();
  const allOtherTargets: ReferenceTarget[] = [];

  for (const service of services) {
    const variables = serviceVariables(serviceSettingRows(view, service.name), service.id);
    const managedExports = storeManagedExports(service, view.environment, domainKey);
    const selfTargets: ReferenceTarget[] = [];
    for (const variable of variables) {
      selfTargets.push({
        key: variable.key,
        ownerSlug: null,
        kind: "self",
        ownerLabel: "This service",
        isSecret: variable.value.type === "sealed",
        description: null,
      });
    }
    for (const exported of managedExports) {
      selfTargets.push({
        key: exported.key,
        ownerSlug: null,
        kind: "managed",
        ownerLabel: "Managed",
        isSecret: false,
        description: exported.description,
      });
    }

    const otherStart = allOtherTargets.length;
    for (const variable of variables) {
      if (!variable.exported) continue;
      allOtherTargets.push({
        key: variable.key,
        ownerSlug: service.name,
        kind: "service",
        ownerLabel: service.name,
        isSecret: variable.value.type === "sealed",
        description: null,
      });
    }
    for (const exported of managedExports) {
      allOtherTargets.push({
        key: exported.key,
        ownerSlug: service.name,
        kind: "managed",
        ownerLabel: service.name,
        isSecret: false,
        description: exported.description,
      });
    }
    const otherEnd = allOtherTargets.length;
    if (!byServiceId.has(service.id)) {
      byServiceId.set(service.id, { selfTargets, otherStart, otherEnd });
    }
  }

  const index: ReferenceTargetsIndex = { byServiceId, allOtherTargets };
  if (!byServices) {
    byServices = new WeakMap();
    referenceTargetsCache.set(view, byServices);
  }
  if (!byDomains) {
    byDomains = new WeakMap();
    byServices.set(services, byDomains);
  }
  byDomains.set(domainKey, index);
  return index;
}

/** What a value's `${{ }}` autocomplete offers: this Service's variables and every other Service's exported ones. */
export function storeReferenceTargets(
  view: EnvironmentView,
  services: readonly ServiceListing[],
  self: string,
  domains: readonly PublicDomainRow[] = EMPTY_DOMAINS,
): ReferenceTarget[] {
  const { byServiceId, allOtherTargets } = indexReferenceTargets(view, services, domains);
  const entry = byServiceId.get(self);
  if (!entry) return [...allOtherTargets];
  return [
    ...entry.selfTargets,
    ...allOtherTargets.slice(0, entry.otherStart),
    ...allOtherTargets.slice(entry.otherEnd),
  ];
}

/** A Sync or On merge row's node lineage, and its variable key when it is one, as the Store reads the RowId. */
function rowAt(row: RowId) {
  const colon = row.indexOf(":");
  if (colon <= 0) return null;
  const at = row.slice(colon + 1);
  return { lineage: row.slice(0, colon), key: at.startsWith("variables.") && at.length > "variables.".length ? at.slice("variables.".length) : null };
}

/**
 * The Service of `services` (a receiving Environment's) that a Sync or On merge row lands in: the one of its node's
 * lineage, matched by `ServiceListing.row` and never by name. None while it is new there or being removed.
 */
export function receivingService(row: RowId, services: readonly ServiceListing[]) {
  const lineage = rowAt(row)?.lineage;
  return lineage === undefined ? undefined : services.find((service) => service.row === `${lineage}:node` && service.change !== "delete");
}

/**
 * What a Sync or On merge sends for secret rows given values typed for them: each value sealed for the Service it lands
 * in, to the key a fresh read returns. A row whose Service is new in the receiver
 * has nothing to seal for: with `unplaced` "drop" its value stays out and the row arrives Not set, with "refuse" the
 * write is refused, since leaving it out would take back an On merge Edit.
 */
export async function receivingValues<T extends { readonly row: RowId; readonly value: string }>(
  sealing: Pick<Sealing, "sealer">, typed: readonly T[], receiver: () => Promise<{ environment: string; services: readonly ServiceListing[] }>,
  unplaced: "drop" | "refuse",
): Promise<(T & { value: SecretValue })[]> {
  const seal = await sealing.sealer();
  const { environment, services } = await receiver();
  return (await Promise.all(typed.map(async (one) => {
    const key = rowAt(one.row)?.key;
    if (!key) throw new Error(`${one.row} is not a variable.`);
    const service = receivingService(one.row, services);
    if (!service && unplaced === "refuse") throw new SealError(UNPLACED);
    if (!service) return [];
    return [{ ...one, value: await seal({ key, value: one.value, target: { environment, service: service.id } }) }];
  }))).flat();
}
