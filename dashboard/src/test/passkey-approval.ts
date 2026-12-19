import { createHash, generateKeyPairSync, type KeyObject, sign } from "node:crypto";
import type { PasskeyAssertion, TrustedPasskey } from "@ployz/sdk";
import { Effect } from "effect";
import { asTestDouble } from "#/lib/test-double";
import { USER_PRESENT } from "#/modules/passkeys/passkey-check.server";
import { passkeyCode } from "@ployz/sdk/authority";
import { passkey as passkeyTable } from "#/modules/passkeys/tables";
import { Database } from "#/server/database.server";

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

export const trusting = (passkey: Pick<TestPasskey, "code">) => ({
  entry: () => Effect.succeed(null),
  trusted: () => Effect.succeed([{ id: "b".repeat(32), server: "machine-2", passkeys: [{ code: passkey.code, trusted: asTestDouble<TrustedPasskey>()({ approved_by: { by: "server" } }) }], keys: null }]),
});
