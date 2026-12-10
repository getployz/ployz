import { createHash, generateKeyPairSync, type KeyObject, sign } from "node:crypto";
import type { PasskeyAssertion, Signed, TrustedPasskey } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { Effect } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { PasskeyTrust, USER_PRESENT } from "#/modules/passkeys/passkey-check.server";
import { passkeyCode, removalApprovalBody } from "@ployz/sdk/authority";
import { relyingPartyOf } from "#/modules/passkeys/passkeys.server";
import { passkey as passkeyTable } from "#/modules/passkeys/tables";
import { removedServer } from "#/modules/proposals/proposal";
import { proposalStatement, statementOperation } from "#/modules/proposals/proposal-statement";
import { decideProposal } from "#/modules/proposals/proposals.server";
import { operationProposals } from "#/modules/proposals/tables";
import { signingInput, statementChallenge } from "#/modules/passkeys/passkey-statement";
import { organizationSealingKey } from "#/modules/machines/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

type Decider = Parameters<typeof decideProposal>[0];

export function testPasskey() {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  const jwk = publicKey.export({ format: "jwk" });
  const key = Buffer.concat([Buffer.of(4), Buffer.from(jwk.x ?? "", "base64url"), Buffer.from(jwk.y ?? "", "base64url")]).toString("base64url");
  const credentialId = createHash("sha256").update(key).digest().subarray(0, 16).toString("base64url");
  return { credentialId, key, code: passkeyCode({ algorithm: "es256", key }), privateKey };
}
export type TestPasskey = ReturnType<typeof testPasskey>;

/** `passkey`'s answer to `challenge` for a page at `rp`. */
export function answer(passkey: { readonly credentialId: string; readonly privateKey: KeyObject }, challenge: Uint8Array, rp: { readonly id: string; readonly origin: string }): PasskeyAssertion {
  const authenticatorData = Buffer.concat([createHash("sha256").update(rp.id).digest(), Buffer.of(USER_PRESENT), Buffer.alloc(4)]);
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

/** The passkey `userId` added, added now if it isn't there yet. A passkey is the person's, the same in every Organization. */
export const passkeyOf = Effect.fn(function* (userId: string) {
  const passkey = added.get(userId) ?? testPasskey();
  added.set(userId, passkey);
  const { drizzle } = yield* Database;
  yield* drizzle.insert(passkeyTable).values({
    userId, code: passkey.code, credentialId: passkey.credentialId, algorithm: "es256", publicKey: passkey.key,
    account: `${userId}@example.com`,
  }).onConflictDoNothing();
  return passkey;
});

/** `decider`'s passkey answering proposal `id`'s statement as the row holds it now, as the card sends it. */
export const signedApproval = Effect.fn(function* (decider: Decider, id: string, signsRemoval = true) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ id: operationProposals.id, steps: operationProposals.steps }).from(operationProposals)
    .where(and(eq(operationProposals.id, id), eq(operationProposals.organizationId, decider.organization.id)));
  const passkey = yield* passkeyOf(decider.userId);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const statement = yield* Effect.promise(() => proposalStatement(row ?? { id, steps: [] }));
  const removes = signsRemoval ? removedServer(row?.steps ?? []) : null;
  if (removes === null) return { approve: { passkey: answer(passkey, yield* Effect.promise(() => statementChallenge(statement, "proposal")), rp) } };
  const body = removalApprovalBody({
    cluster: Buffer.alloc(32, 7).toString("base64"), machine: removes, operation: yield* Effect.promise(() => statementOperation(statement)),
    issued_at: Date.now(), signer: "passkey",
  });
  return { approve: { removal: { body, signatures: [], assertions: [answer(passkey, yield* Effect.promise(() => statementChallenge(body, "workflow")), rp)] } } };
});

export const trusting = (passkey: Pick<TestPasskey, "code">) => ({
  entry: () => Effect.succeed(null),
  trusted: () => Effect.succeed([{ id: "b".repeat(32), server: "machine-2", passkeys: [{ code: passkey.code, trusted: asTestDouble<TrustedPasskey>()({ approved_by: { by: "server" } }) }], keys: null }]),
});

/** Approve proposal `id` as `decider`, signed with their passkey, which the Servers trust. */
export const approveSigned = (decider: Decider, id: string, signsRemoval = true) =>
  Effect.gen(function* () {
    const decision = yield* signedApproval(decider, id, signsRemoval);
    const passkey = yield* passkeyOf(decider.userId);
    return yield* decideProposal(decider, id, decision).pipe(Effect.provideService(PasskeyTrust, trusting(passkey)));
  });

export const sessionApproval = Effect.fn(function* (
  decider: Decider, id: string, cluster: string, window: { readonly issued_at: number; readonly expires_at: number }, forgedKey?: KeyObject,
) {
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationSealingKey).values({ organizationId: decider.organization.id, publicKey: cluster }).onConflictDoNothing();
  const [row] = yield* drizzle.select({ id: operationProposals.id, steps: operationProposals.steps }).from(operationProposals)
    .where(and(eq(operationProposals.id, id), eq(operationProposals.organizationId, decider.organization.id)));
  const passkey = yield* passkeyOf(decider.userId);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const key = Buffer.from(publicKey.export({ format: "jwk" }).x ?? "", "base64url").toString("hex");
  const grantBody = JSON.stringify({ cluster, key, ...window, signer: "passkey" });
  const grant: Signed = { body: grantBody, signatures: [], assertions: [answer(passkey, yield* Effect.promise(() => statementChallenge(grantBody, "session")), rp)] };
  const statement = yield* Effect.promise(() => proposalStatement(row ?? { id, steps: [] }));
  const signature = sign(null, signingInput(statement, "proposal"), forgedKey ?? privateKey).toString("hex");
  return { approve: { session: { body: statement, signatures: [{ key, signature }], session: grant } } };
});
