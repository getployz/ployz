/** @data-source org-store: readiness only, once per organization; the change stream keeps tables fresh */
import { queryOptions, useSuspenseQuery } from "@tanstack/react-query";
import { preloadCollections } from "./query-collection";
import { collectionNames } from "./read.contract";
import { readOrgStoreBatchServerFn } from "./read.functions";
import { collectionKey, orgStoreKey, type CollectionScope } from "./scope";
import { useCollectionScope } from "./use-collection-scope";
import { orgStoreTables } from "./collections";
/** The Org Store's single readiness signal: every table loaded. */
export function orgStoreOptions(organizationSlug: string, scope: CollectionScope) {
  return queryOptions({
    queryKey: orgStoreKey(scope, organizationSlug),
    // Readiness happens once; each table keeps itself fresh after that.
    staleTime: Infinity,
    // A table's first load fails at once, so the gate shows its error at once. Each table retries its own refreshes.
    retry: false,
    queryFn: async () => {
      const missing = collectionNames.filter(
        (table) => scope.queryClient.getQueryData(collectionKey(scope, organizationSlug, table)) === undefined,
      );
      if (missing.length > 1) {
        const batch = await readOrgStoreBatchServerFn({ data: { organizationSlug, userId: scope.userId } });
        for (const table of missing) {
          const key = collectionKey(scope, organizationSlug, table);
          if (scope.queryClient.getQueryData(key) === undefined) {
            const entry = batch[table];
            scope.queryClient.setQueryData(key, { rows: entry.rows, cursor: entry.cursor });
          }
        }
      }
      await preloadCollections(Object.values(orgStoreTables).map((get) => get(organizationSlug, scope)));
      return true;
    },
  });
}

/** Suspends until the Org Store is ready. Only the dashboard shell's content gate calls this. */
export function useOrgStoreGate(organizationSlug: string) {
  useSuspenseQuery(orgStoreOptions(organizationSlug, useCollectionScope()));
}
