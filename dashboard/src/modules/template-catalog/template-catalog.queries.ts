/** @data-source remote: the online template catalog, read through Cloud on demand; the list is kept five minutes, a spec is read fresh when a person picks it */
import { queryOptions, useQuery } from "@tanstack/react-query";
import { readCatalogTemplatesServerFn, readTemplateSpecServerFn } from "./template-catalog.functions";

/** The online template catalog's templates, with their icons. */
export const catalogTemplatesOptions = () => queryOptions({
  queryKey: ["template-catalog"],
  queryFn: () => readCatalogTemplatesServerFn(),
  staleTime: 5 * 60_000,
});

/** The catalog's templates once read; undefined while loading or when the catalog can't be reached. */
export function useCatalogTemplates() {
  const { data } = useQuery(catalogTemplatesOptions());
  return data?.ok ? data.value : undefined;
}

/** Template `id`'s latest spec, fetched when a person picks it. */
export const templateSpecOptions = (id: string) => queryOptions({
  queryKey: ["template-catalog", id],
  queryFn: () => readTemplateSpecServerFn({ data: { id } }),
  staleTime: 0,
});
