import type { EnvironmentListing } from "@ployz/sdk";

export function startFromChoices(environments: readonly EnvironmentListing[]) {
  return environments
    .filter((environment) => environment.pull_request === undefined && environment.removal === null)
    .map((environment) => ({
      name: environment.name,
      never: environment.default ? "not allowed" : null,
    }));
}
