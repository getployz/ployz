import { createHash, generateKeyPairSync, type KeyObject, sign } from "node:crypto";
import type { PasskeyAssertion, TrustedPasskey } from "@ployz/sdk";
import { and, eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { PasskeyTrust } from "#/modules/passkeys/passkey-check.server";
import { codeOfPasskeyKey } from "#/modules/passkeys/passkey-key";
import { relyingPartyOf } from "#/modules/passkeys/passkeys.server";
import { passkeyRequest } from "#/modules/passkeys/tables";
import { proposalStatement } from "#/modules/proposals/proposal-statement";
import { decideProposal } from "#/modules/proposals/proposals.server";
import { operationProposals } from "#/modules/proposals/tables";
import { statementChallenge } from "#/modules/passkeys/passkey-statement";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

type Decider = Parameters<typeof decideProposal>[0];

/** A P-256 passkey that answers like an authenticator on `origin`: user present and verified. */
export function testPasskey() {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const jwk = publicKey.export({ format: "jwk" });
  const key = Buffer.concat([Buffer.of(4), Buffer.from(jwk.x ?? "", "base64url"), Buffer.from(jwk.y ?? "", "base64url")]).toString("base64url");
  const credentialId = createHash("sha256").update(key).digest("base64url").slice(0, 22);
  return { credentialId, key, code: codeOfPasskeyKey({ algorithm: "es256", key }), privateKey };
}
export type TestPasskey = ReturnType<typeof testPasskey>;

/** `passkey`'s answer to `challenge` for a page at `rp`. */
export function answer(passkey: { readonly credentialId: string; readonly privateKey: KeyObject }, challenge: Uint8Array, rp: { readonly id: string; readonly origin: string }): PasskeyAssertion {
  const authenticatorData = Buffer.concat([createHash("sha256").update(rp.id).digest(), Buffer.of(0x05), Buffer.alloc(4)]);
  const clientData = Buffer.from(JSON.stringify({ type: "webauthn.get", challenge: Buffer.from(challenge).toString("base64url"), origin: rp.origin, crossOrigin: false }));
  const signature = sign("sha256", Buffer.concat([authenticatorData, createHash("sha256").update(clientData).digest()]), { key: passkey.privateKey, dsaEncoding: "der" });
  return {
    credential_id: passkey.credentialId,
    authenticator_data: authenticatorData.toString("base64url"),
    client_data_json: clientData.toString("base64url"),
    signature: signature.toString("base64url"),
  };
}

const added = new Map<string, TestPasskey>();

/** The passkey `userId` added in `organizationId`, added now if it isn't there yet. */
export const passkeyOf = Effect.fn(function* (organizationId: string, userId: string) {
  const passkey = added.get(`${organizationId}:${userId}`) ?? testPasskey();
  added.set(`${organizationId}:${userId}`, passkey);
  const { drizzle } = yield* Database;
  yield* drizzle.insert(passkeyRequest).values({
    organizationId, userId, code: passkey.code, credentialId: passkey.credentialId, algorithm: "es256", publicKey: passkey.key,
    account: `${userId}@example.com`, expiresAt: sql`now() + interval '1 day'`,
  }).onConflictDoNothing();
  return passkey;
});

/** `decider`'s passkey answering proposal `id`'s statement as the row holds it now, as the card sends it. */
export const signedApproval = Effect.fn(function* (decider: Decider, id: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ id: operationProposals.id, steps: operationProposals.steps }).from(operationProposals)
    .where(and(eq(operationProposals.id, id), eq(operationProposals.organizationId, decider.organization.id)));
  const passkey = yield* passkeyOf(decider.organization.id, decider.userId);
  const challenge = yield* Effect.promise(async () => statementChallenge(await proposalStatement(row ?? { id, steps: [] }), "proposal"));
  return { approve: { passkey: answer(passkey, challenge, relyingPartyOf((yield* AppConfig).app.url)) } };
});

/** The Servers answering that they trust `passkey`, and only it. */
export const trusting = (passkey: Pick<TestPasskey, "code">) => ({
  trusted: () => Effect.succeed([{ id: "b".repeat(32), server: "machine-2", passkeys: [{ code: passkey.code, trusted: asTestDouble<TrustedPasskey>()({}) }], keys: null }]),
});

/** Approve proposal `id` as `decider`, signed with their passkey, which the Servers trust. */
export const approveSigned = (decider: Decider, id: string) =>
  Effect.gen(function* () {
    const decision = yield* signedApproval(decider, id);
    const passkey = yield* passkeyOf(decider.organization.id, decider.userId);
    return yield* decideProposal(decider, id, decision).pipe(Effect.provideService(PasskeyTrust, trusting(passkey)));
  });
