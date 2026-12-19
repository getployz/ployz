import { firstServerRegion as firstRegion, parseRegion, parseRegionName } from "@ployz/sdk/config";
import { Schema } from "effect";
import { DEFAULT_REGION, regionName, type RegionOption } from "#/modules/machines/server-regions";
import { type NamedRegion } from "#/modules/config-store/store-view-types";

export const REGION_RULE = "A region is up to 63 letters, digits, hyphens, underscores and dots.";

export function isRegionKey(value: string): boolean {
  try {
    parseRegion(value);
    return true;
  } catch {
    return false;
  }
}

export const RegionSchema = Schema.String.check(Schema.makeFilter<string>((value) => isRegionKey(value) ? undefined : REGION_RULE));

const NAME_RULE = "A region’s name is 1 to 40 characters on one line.";

export function regionNameProblem(name: string): string | null {
  try {
    parseRegionName(name);
    return null;
  } catch {
    return NAME_RULE;
  }
}

export function regionLabels(machines: readonly { readonly region: string | null }[]): string[] {
  return [...new Set([DEFAULT_REGION, ...machines.flatMap(({ region }) => region === null || !isRegionKey(region) ? [] : [region])])].sort();
}

export function firstServerRegion(
  machines: readonly { readonly subnet: string | null; readonly joinedAt: number | null; readonly region: string | null }[],
): string {
  return firstRegion(machines.map(({ subnet, joinedAt, region }) => ({ subnet, joined: joinedAt, region })));
}

export function regionOptions(
  machines: readonly { readonly name: string; readonly region: string | null }[],
  names: readonly NamedRegion[] | undefined,
  kept: readonly string[] = [],
): RegionOption[] {
  const servers = new Map<string, string[]>([...kept, ...(names ?? []).map(({ key }) => key)].map((key) => [key, []]));
  for (const { name, region } of machines) {
    const key = region?.toLowerCase();
    if (key !== undefined && isRegionKey(key)) servers.set(key, [...(servers.get(key) ?? []), name]);
  }
  const regions = [...servers].map(([key, held]) => ({ key, name: regionName(key, names) ?? key, servers: held.sort() }));
  return regions.sort((a, b) => a.name.localeCompare(b.name));
}
