import type { PostedVersion } from "@ployz/sdk";
import { signPlanned } from "#/modules/deploy-approval/deploy-tap";
import type { DoorsWant } from "#/modules/ingress/doors.states";
import { prepareSwitchTapServerFn } from "#/modules/ingress/doors.functions";
import type { SessionOwner } from "#/modules/passkeys/browser-session";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";

/**
 * The versions a switch to `to` carries for what it redeploys under the addresses it moves to, signed with one passkey
 * prompt, or none in a live session. Throws why it can't switch.
 */
export async function signSwitch(organizationSlug: string, to: DoorsWant, owner: SessionOwner | null) {
  const tap = await prepareSwitchTapServerFn({ data: { organizationSlug, to } });
  if (tap.kind === "refused") throw new Error(tap.message);
  const signed: Record<string, PostedVersion[]> = {};
  for (const { place, plan, tap: servers } of tap.environments) {
    if (servers.kind !== "ready") continue;
    try {
      signed[place] = await signPlanned(plan, servers, owner);
    } catch (error) {
      throw error instanceof Error && error.name === "NotAllowedError" ? new Error(passkeyDeclined(error).problem.message) : error;
    }
  }
  return signed;
}
