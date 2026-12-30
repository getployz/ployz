import { namespaceForPlace, placeOf } from "@ployz/sdk/config";
import { refused } from "#/lib/refusal";

export type EnvironmentPlace = { readonly namespace: string; readonly project: string; readonly environment: string };

export function environmentOf(namespace: string): { readonly project: string; readonly environment: string } | null {
  let place: ReturnType<typeof placeOf>;
  try {
    place = placeOf(namespace);
  } catch {
    return null;
  }
  return place.kind === "environment" ? { project: place.project, environment: place.environment } : null;
}

export function environmentLabel(namespace: string) {
  const place = environmentOf(namespace);
  return place === null ? namespace : `${place.project} / ${place.environment}`;
}

export type EnvironmentScope = { readonly project?: string | undefined; readonly environment?: string | undefined };

export function findEnvironment(known: ReadonlyArray<string>, scope: EnvironmentScope) {
  const places = [...new Set(known)].flatMap((namespace) => {
    const place = environmentOf(namespace);
    return place === null ? [] : [{ namespace, ...place }];
  }).filter((place) => (scope.project === undefined || place.project === scope.project)
    && (scope.environment === undefined || place.environment === scope.environment))
    .sort((a, b) => a.project.localeCompare(b.project) || a.environment.localeCompare(b.environment));
  const [only, ...more] = places;
  if (only !== undefined && more.length === 0) return { ok: true, found: only satisfies EnvironmentPlace } as const;
  if (only === undefined && scope.project !== undefined && scope.environment !== undefined) {
    let namespace: string;
    try {
      namespace = namespaceForPlace(scope.project, scope.environment);
    } catch (error) {
      return refused("invalid_argument", error instanceof Error ? error.message : "Expected a Project and Environment name.");
    }
    return { ok: true, found: { namespace, project: scope.project, environment: scope.environment } satisfies EnvironmentPlace } as const;
  }
  if (only === undefined) {
    const named = [scope.project, scope.environment].filter((name) => name !== undefined).join("/");
    return refused("not_found", named === "" ? "This Organization has no Environment Cloud knows." : `No Environment ${named} in this Organization.`);
  }
  return refused("invalid_argument", `Name the Project and Environment: ${places.map((place) => `${place.project}/${place.environment}`).join(", ")}.`);
}
