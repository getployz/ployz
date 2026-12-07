import type { pendingPasskeyJoinsServerFn } from "#/modules/machines/add-server/passkey-join.functions";

export type PendingJoin = Awaited<ReturnType<typeof pendingPasskeyJoinsServerFn>>[number];

export function cannotApprove({ expected, credentialId, code }: PendingJoin): string | null {
  if (expected === null || credentialId !== null) return null;
  return expected.kind === "passkey"
    ? `This server trusts only passkey ${expected.code}, which isn't yours. Ask the person who added it to approve it.`
    : `This server trusts only device ${expected.code}. On that computer, run ployz device approve --join ${code}.`;
}
