import type { JoinApproval, MachineId } from "@ployz/sdk";
import type { PendingJoin } from "#/modules/machines/add-server/passkey-join.server";
import { joinCode } from "#/modules/machines/join-code.server";

const join = (id: string, name: string, seed: number): JoinApproval => {
  const now = Date.now();
  const publicKey = Array.from({ length: 32 }, () => seed);
  return {
    cluster: "verify-cluster",
    machine: {
      // SAFETY: a fixed 32-digit hex ID, the shape a Machine ID has.
      id: id as MachineId,
      name, subnet: `10.210.${seed}.0/24`, public_key: publicKey, advertised_endpoints: [],
      policy: { labels: {}, accepts_builds: true, accepts_services: true, accepts_ingress: true },
    },
    network: "10.210.0.0/16",
    sealing_recipient: publicKey,
    devices: [],
    admitting_machines: [],
    bootstrap: [],
    issued_at: now,
    expires_at: now + 15 * 60_000,
    signer: "verify-device",
  };
};

const pending = (approval: JoinApproval, rest: Omit<PendingJoin, "join" | "code">): PendingJoin =>
  ({ join: approval, code: joinCode(approval.machine.id, approval.machine.public_key), ...rest });

const DEVICE = { kind: "device", code: "fqbdglu2gu" } as const;

/**
 * The joins `FAKE_SERVERS` shows: s011 still approved by the `ployz server add` that started it, s012 whose CLI stopped
 * before approving it, and s013 from an install line, waiting for anyone's passkey.
 */
export const verifyPendingJoins = (): PendingJoin[] => [
  pending(join("a011a011a011a011a011a011a011a011", "s011", 11), { expected: DEVICE, credentialId: null, approving: true }),
  pending(join("a012a012a012a012a012a012a012a012", "s012", 12), { expected: DEVICE, credentialId: null, approving: false }),
  pending(join("a013a013a013a013a013a013a013a013", "s013", 13), { expected: null, credentialId: null, approving: false }),
];
