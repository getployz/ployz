import { type TemplateIndexEntry } from "#/modules/config-store/store-view-types";

/** A catalog template as the gallery shows it: its index entry, with its icon inline. */
export type CatalogTemplate = TemplateIndexEntry & { readonly iconUrl: string | null };

/** The catalog entry a Service's Template stamp names, if the catalog has it. */
export const catalogEntry = (
  template: { id: string } | null | undefined,
  catalog: readonly TemplateIndexEntry[] | undefined,
) => template == null ? undefined : catalog?.find((entry) => entry.id === template.id);

/** Whether a Service came from a database template: its view leads with private networking, and its own Volume goes with it. */
export const isDatabaseTemplate = (
  template: { id: string } | null | undefined,
  catalog: readonly TemplateIndexEntry[] | undefined,
) => catalogEntry(template, catalog)?.kind === "database";

/** A Service Template as people read it: its catalog name, else its id. */
export const templateLabel = (template: { id: string }, catalog: readonly TemplateIndexEntry[] | undefined) =>
  catalogEntry(template, catalog)?.name ?? template.id;
