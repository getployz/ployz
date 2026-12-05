import type { EnvironmentListing } from "@ployz/sdk";

/**
 * The Environments a preview may copy, each with why it never may: the default Environment, production, holds the
 * secrets pull request code nobody reviewed must never run with. A PR Environment, which the Store refuses, and one being
 * deleted aren't listed.
 */
export function startFromChoices(environments: readonly EnvironmentListing[]) {
  return environments
    .filter((environment) => environment.pull_request === undefined && environment.removal === null)
    .map((environment) => ({
      name: environment.name,
      never: environment.default ? "not allowed" : null,
    }));
}
