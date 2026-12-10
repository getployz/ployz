/** @data-source remote: the online template catalog, read through Cloud on demand; cached for 10 minutes */
import { queryOptions, useQuery } from "@tanstack/react-query";
import { readCatalogTemplatesServerFn, readTemplateSpecServerFn } from "./template-catalog.functions";

const CATALOG_STALE_MS = 10 * 60_000;

/** The online template catalog's templates, with their icons. */
export const catalogTemplatesOptions = () => queryOptions({
  queryKey: ["template-catalog"],
  queryFn: () => readCatalogTemplatesServerFn(),
  staleTime: CATALOG_STALE_MS,
});

/** The catalog's templates once read; undefined while loading or when the catalog can't be reached. */
export function useCatalogTemplates() {
  const { data } = useQuery(catalogTemplatesOptions());
  return data?.ok ? data.value : undefined;
}

/** Template `id`'s latest spec, as `variant` or its default, fetched when a person picks it. */
export const templateSpecOptions = (id: string, variant?: string) => queryOptions({
  queryKey: ["template-catalog", id, variant ?? null],
  queryFn: () => readTemplateSpecServerFn({ data: variant === undefined ? { id } : { id, variant } }),
  staleTime: CATALOG_STALE_MS,
});
