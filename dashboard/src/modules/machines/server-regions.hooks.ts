import type { ConfigView, NamedRegion } from "@ployz/sdk";
import { keepPreviousData, useQueries } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useCollectionScope } from "#/collections/use-collection-scope";
import type { StoreResult } from "#/modules/config-store/store.contract";
import { queryOf, storeViewOptions, storeViewPrefix } from "#/modules/config-store/store-view.queries";
import { toast } from "sonner";
import { isUnauthorized, toErrorMessage } from "#/lib/error-message";
import { useStoreWriter } from "#/modules/config-store/store-write";
import type { RegionOption } from "#/modules/machines/server-regions";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";

/**
 * The Organization's regions with their names: those the Servers' `labels` hold and those given a name. Undefined
 * until the Store first answers, and unread while `labels` is undefined; empty after a refusal or a failed read.
 */
function useRegions(organizationSlug: string, labels: readonly string[] | undefined): readonly NamedRegion[] | undefined {
  const scope = useCollectionScope();
  const [read] = useQueries({ queries: [{
    ...storeViewOptions(organizationSlug, scope, { query: "regions", labels: [...labels ?? []] }),
    enabled: labels !== undefined,
    // The labels are in the query key; keep the names shown while the new key loads.
    placeholderData: keepPreviousData,
  }] });
  if (read.data?.ok) return read.data.value.regions;
  return read.data !== undefined || read.isError ? [] : undefined;
}

/** A new Environment takes the first Server's region. Without a current observation, the Store uses its default. */
export function useNewEnvironmentRegion(organizationSlug: string) {
  const { status, machines } = useRuntimeLens(organizationSlug);
  return {
    settled: status !== "connecting",
    async resolveRegion() {
      if (status !== "observed") return null;
      const { firstServerRegion } = await import("./server-region-rules");
      return firstServerRegion(machines);
    },
  };
}

function useRegionRules() {
  const [rules, setRules] = useState<typeof import("./server-region-rules")>();
  useEffect(() => {
    let active = true;
    void import("./server-region-rules").then(setRules, () => {
      if (active) toast.error("Couldn’t load region choices. Reload to try again.", { id: "region-choices" });
    });
    return () => { active = false; };
  }, []);
  return rules;
}

export function useMachineRegions(organizationSlug: string, machines: readonly { readonly region: string | null }[]) {
  const rules = useRegionRules();
  const labels = rules?.regionLabels(machines);
  const regions = useRegions(organizationSlug, labels);
  return { labels, regions };
}

export type NewRegion =
  | { readonly kind: "checking" }
  | { readonly kind: "new"; readonly key: string }
  | { readonly kind: "refused"; readonly message: string };

const SETTLE_MS = 300;

const CHECK_FAILED = "Couldn't check this name. Try again.";

/**
 * Asks the Store, once typing pauses, what each of `names` makes as a new region: its key, or why it can't be one.
 */
export function useNewRegions(organizationSlug: string, names: readonly string[], labels: readonly string[]): (name: string) => NewRegion {
  const scope = useCollectionScope();
  const typed = [...new Set(names.map((name) => name.trim()).filter((name) => name !== ""))].sort();
  const [checked, setChecked] = useState(typed);
  useEffect(() => {
    const timer = setTimeout(() => setChecked(typed), SETTLE_MS);
    return () => clearTimeout(timer);
  }, [typed.join("\n")]);
  const reads = useQueries({
    queries: checked.map((name) => storeViewOptions(organizationSlug, scope, { query: "new_region", name, labels: [...labels] })),
  });
  return (name) => {
    const read = reads[checked.indexOf(name.trim())];
    if (read === undefined || read.isPending) return { kind: "checking" };
    if (read.data?.ok) return { kind: "new", key: read.data.value.key };
    return { kind: "refused", message: read.data?.refusal.message ?? CHECK_FAILED };
  };
}

/** The Store's refusals of a name that the caller shows itself, as the rest toast. */
const NAME_REFUSALS = ["invalid_argument", "conflict", "not_found"];

/**
 * Gives a region a name, shown in every cached list of regions once the Store has taken it. A refusal rejects with
 * `StoreRefused` for the caller to show; `labels` are the Servers' `region` labels, which the Store checks the key
 * against, and `creates` says the region is the one an enrollment is about to make.
 */
export function useNameRegion(organizationSlug: string) {
  const { queryClient } = useCollectionScope();
  const writer = useStoreWriter(organizationSlug);
  return async (region: NamedRegion, labels: readonly string[], creates = false) => {
    const command = { command: "name_region" as const, key: region.key, name: region.name, labels: [...labels] };
    await writer.commit(creates ? { ...command, creates } : command, NAME_REFUSALS);
    queryClient.setQueriesData<StoreResult<ConfigView>>(
      { queryKey: storeViewPrefix(organizationSlug), predicate: (query) => queryOf(query)?.query === "regions" },
      (result) => withName(result, region),
    );
  };
}

export function nameNotSaved<Cause>(region: NamedRegion, error: Cause) {
  if (isUnauthorized(error)) return;
  toast.error(`${region.name} is set, but its name wasn’t saved.`, {
    description: `${toErrorMessage(error, "Ployz Cloud couldn’t save it.")} It shows as ${region.key} until you rename it from Servers.`,
  });
}

function withName(result: StoreResult<ConfigView> | undefined, region: NamedRegion) {
  if (result?.ok !== true || result.value.view !== "regions") return result;
  const regions = [...result.value.regions.filter((each) => each.key !== region.key), region].sort((a, b) => a.key.localeCompare(b.key));
  return { ok: true, value: { ...result.value, regions } } as const;
}

/**
 * The regions a choice offers: those the Servers are in, with the names they were given, and each of `kept` even when no
 * Server is in it. None until the Servers have been read.
 */
export function useRegionOptions(organizationSlug: string, kept: readonly string[] = []): RegionOption[] {
  const { machines, status } = useRuntimeLens(organizationSlug);
  const rules = useRegionRules();
  // Read once the Servers are known: a read with no labels yet is asked again under another key when they arrive.
  const names = useRegions(organizationSlug, status === "connecting" ? undefined : rules?.regionLabels(machines));
  return rules?.regionOptions(machines, names, kept) ?? [];
}
