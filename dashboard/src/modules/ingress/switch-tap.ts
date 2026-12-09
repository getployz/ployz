import type { PostedVersion } from "@ployz/sdk";
import { signedAs, signPlanned } from "#/modules/deploy-approval/deploy-tap";
import type { DoorsWant } from "#/modules/ingress/doors.states";
import { prepareSwitchTapServerFn } from "#/modules/ingress/doors.functions";
import type { SessionOwner } from "#/modules/passkeys/browser-session";
import { passkeyDeclined } from "#/modules/passkeys/passkey-statement";

export async function signSwitch(organizationSlug: string, to: DoorsWant, owner: SessionOwner | null) {
  const tap = await prepareSwitchTapServerFn({ data: { organizationSlug, to } });
  if (tap.kind === "refused") throw new Error(tap.message);
  const signed: Record<string, PostedVersion[]> = {};
  for (const { place, plan, tap: servers } of tap.environments) {
    if (servers.kind !== "ready") continue;
    try {
      const kept = signed[place] ?? [];
      const same = (version: PostedVersion) => kept.some((held) => {
        const [a, b] = [signedAs(held), signedAs(version)];
        return a !== null && b !== null && a.service === b.service && a.digest === b.digest;
      });
      const fresh = (await signPlanned(plan, servers, owner)).filter((version) => !same(version));
      signed[place] = [...kept, ...fresh];
    } catch (error) {
      throw error instanceof Error && error.name === "NotAllowedError" ? new Error(passkeyDeclined(error).problem.message) : error;
    }
  }
  return signed;
}
