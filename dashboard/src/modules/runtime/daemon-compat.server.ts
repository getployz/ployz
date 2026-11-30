import "@tanstack/react-start/server-only";
import type { Machine, RuntimeView } from "@ployz/sdk";
import { Effect } from "effect";
import { viewServers, requirements, serversLacking, type Requirement } from "#/modules/runtime/daemon-compat";
import { firstRuntimeRows } from "#/modules/runtime/organization-runtime.server";

/** The Servers `include` picks from `view`, every one by default, whose records say they can't run EnsureContainer. */
export const lackingEnsure = (view: RuntimeView | null, include?: (machine: Machine) => boolean) =>
  serversLacking(viewServers(view, include), requirements.ensureContainer);

/** The Servers whose records say they lack `requirement`. No answer names none: the call is attempted. */
export const serversLackingIn = (organizationId: string, requirement: Requirement) => firstRuntimeRows(organizationId).pipe(
  Effect.map((view) => serversLacking(viewServers(view), requirement)),
  Effect.orElseSucceed((): string[] => []),
);

/**
 * The Servers whose records say they can't run EnsureContainer. A Deploy's plan can create or remove a Container on any
 * Server, and Cloud only reads it as it runs, so a Deploy counts them all. A Server Cloud can't read is attempted, as
 * are all of them when there are no rows.
 */
export const serversLackingEnsure = (organizationId: string) => serversLackingIn(organizationId, requirements.ensureContainer);
