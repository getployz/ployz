/** A region by its key, with the name it was given or its built-in one. */
export type NamedRegion = { key: string; name: string };

export const DEFAULT_REGION = "default";

/** Labels compare without case, as placement does. */
export function regionOf(label: string | null, regions: readonly NamedRegion[]): NamedRegion | undefined {
  const key = label?.toLowerCase();
  return regions.find((region) => region.key === key);
}

/**
 * The region's name, or the label itself when it is no region's. Null with no label or before the names arrive.
 */
export function regionName(label: string | null, regions: readonly NamedRegion[] | undefined): string | null {
  if (label === null || regions === undefined) return null;
  return regionOf(label, regions)?.name ?? label;
}

/** A region an Environment or a Service can run in. */
export type RegionOption = { readonly key: string; readonly name: string; readonly servers: readonly string[] };
