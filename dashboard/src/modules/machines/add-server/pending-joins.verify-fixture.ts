import type { JoinApproval } from "@ployz/sdk";
import type { PendingJoin } from "#/modules/machines/add-server/passkey-join.server";
import { joinCode } from "#/modules/machines/join-code.server";
import { machineFixture } from "#/modules/runtime/runtime-rows.test-fixture";

const join = (id: string, name: string, seed: number): JoinApproval => {
  const now = Date.now();
  const publicKey = Array.from({ length: 32 }, () => seed);
  return {
    cluster: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    machine: {
      id: machineFixture(id, name).id,
      name, subnet: `10.210.${seed}.0/24`, advertised_endpoints: [],
      public_key: publicKey, waypost_key: Array.from({ length: 32 }, () => seed + 32),
      policy: { labels: {}, accepts_builds: true, accepts_services: true, accepts_ingress: true },
    },
    network: "10.210.0.0/16",
    sealing_recipient: publicKey,
    devices: [],
    admitting_machines: [],
    bootstrap: [],
    issued_at: now,
    expires_at: now + 15 * 60_000,
    signer: "passkey",
  };
};

const pending = (approval: JoinApproval, rest: Omit<PendingJoin, "join" | "code">): PendingJoin =>
  ({ join: approval, code: joinCode(approval.machine.id, approval.machine.public_key, approval.machine.waypost_key), ...rest });

const DEVICE = { kind: "device", code: "fqbdglu2gu" } as const;

export const verifyPendingJoins = (): PendingJoin[] => [
  pending(join("a011a011a011a011a011a011a011a011", "s011", 11), { expected: DEVICE, credentialId: null, cliApproving: true }),
  pending(join("a012a012a012a012a012a012a012a012", "s012", 12), { expected: DEVICE, credentialId: null, cliApproving: false }),
  pending(join("a013a013a013a013a013a013a013a013", "s013", 13), { expected: null, credentialId: null, cliApproving: false }),
];
