import type { EnvironmentListing } from "@ployz/sdk";

/**
 * The Environments a preview may copy, each with why it never may: production and Protected Environments hold the
 * secrets pull request code nobody reviewed must never run with. A PR Environment, which the Store refuses, and one being
 * deleted aren't listed.
 */
export function startFromChoices(environments: readonly EnvironmentListing[], protectedIds: readonly string[]) {
  return environments
    .filter((environment) => environment.pull_request === undefined && environment.removal === null)
    .map((environment) => ({
      name: environment.name,
      never: protectedIds.includes(environment.id) ? "Protected" : environment.name === "production" ? "not allowed" : null,
    }));
}
