import "@tanstack/react-start/server-only";
import { createHash, createPublicKey, verify } from "node:crypto";
import type { PasskeyAssertion } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { Context, Effect, Option, Schema } from "effect";
import { deviceCode } from "@ployz/sdk/authority";
import type { PasskeyKey } from "#/modules/passkeys/passkey-key";
import { entryTrust, relyingPartyOf, trustedPasskeys } from "#/modules/passkeys/passkeys.server";
import { passkey } from "#/modules/passkeys/tables";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

export const PasskeyTrust = Context.Reference<{ readonly entry: typeof entryTrust; readonly trusted: typeof trustedPasskeys }>("ployz/PasskeyTrust", {
  defaultValue: () => ({ entry: entryTrust, trusted: trustedPasskeys }),
});

const ClientData = Schema.fromJsonString(Schema.Struct({
  type: Schema.String,
  challenge: Schema.String,
  origin: Schema.String,
  crossOrigin: Schema.optional(Schema.Boolean),
}));
const decodeClientData = Schema.decodeUnknownOption(ClientData);

const USER_PRESENT = 0x01;
const USER_VERIFIED = 0x04;

/** The key a Server stores as a public key Node can verify with. */
const publicKeyOf = (key: PasskeyKey) => {
  const bytes = Buffer.from(key.key, "base64url");
  return key.algorithm === "eddsa"
    ? createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: bytes.toString("base64url") }, format: "jwk" })
    : createPublicKey({ key: { kty: "EC", crv: "P-256", x: bytes.subarray(1, 33).toString("base64url"), y: bytes.subarray(33, 65).toString("base64url") }, format: "jwk" });
};

/**
 * Whether `assertion` is `key`'s user-verified answer to `challenge`, made on `rp`'s origin: the check a Server runs
 * in `Passkey::verify_assertion`.
 */
export function answers(key: PasskeyKey, assertion: PasskeyAssertion, challenge: Uint8Array, rp: { readonly id: string; readonly origin: string }) {
  const clientJson = Buffer.from(assertion.client_data_json, "base64url");
  const client = decodeClientData(clientJson.toString("utf8"));
  if (Option.isNone(client)) return false;
  const { type, challenge: answered, origin, crossOrigin } = client.value;
  if (type !== "webauthn.get" || answered !== Buffer.from(challenge).toString("base64url") || crossOrigin === true || origin !== rp.origin) return false;
  const data = Buffer.from(assertion.authenticator_data, "base64url");
  const flags = data[32];
  if (flags === undefined || !data.subarray(0, 32).equals(createHash("sha256").update(rp.id).digest())) return false;
  if ((flags & USER_PRESENT) === 0 || (flags & USER_VERIFIED) === 0) return false;
  const signed = Buffer.concat([data, createHash("sha256").update(clientJson).digest()]);
  const signature = Buffer.from(assertion.signature, "base64url");
  try {
    return key.algorithm === "eddsa"
      ? verify(null, signed, publicKeyOf(key), signature)
      : verify("sha256", signed, { key: publicKeyOf(key), dsaEncoding: "der" }, signature);
  } catch {
    return false;
  }
}

export const NOT_YOUR_PASSKEY = "Use one of your own passkeys, from Account, Passkeys.";
export const UNTRUSTED_PASSKEY = "Your servers don't trust that passkey. Use one they trust.";
export const UNREACHED_PASSKEY = "Couldn't reach your servers to check your passkey. Try again.";

/**
 * Why `assertion` isn't `userId`'s answer to `challenge` in the Organization, or null when it is: it must come from a
 * passkey they added, check out against its key, and be trusted by a Server that answers. An Organization with no
 * Server yet takes any passkey they added. `mismatch` is what to say when the answer is to another challenge.
 */
export const passkeyRefusal = Effect.fn("Passkeys.refusal")(function* (
  organizationId: string,
  userId: string,
  assertion: PasskeyAssertion,
  challenge: Uint8Array,
  mismatch: string,
) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ code: passkey.code, algorithm: passkey.algorithm, publicKey: passkey.publicKey })
    .from(passkey)
    .where(and(eq(passkey.userId, userId), eq(passkey.credentialId, assertion.credential_id)))
    .limit(1);
  if (row === undefined) return NOT_YOUR_PASSKEY;
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  // SAFETY: the passkey_algorithm check admits only these two names.
  if (!answers({ algorithm: row.algorithm, key: row.publicKey }, assertion, challenge, rp)) return mismatch;
  const trust = yield* PasskeyTrust;
  const entry = yield* trust.entry(organizationId);
  if (entry?.passkeys.includes(row.code) === true) return null;
  const servers = yield* trust.trusted(organizationId);
  if (servers === null) return UNREACHED_PASSKEY;
  if (servers.length === 0) return null;
  const answered = servers.flatMap(({ passkeys }) => passkeys ?? []);
  if (servers.every(({ passkeys }) => passkeys === null)) return UNREACHED_PASSKEY;
  return answered.some((passkey) => passkey.code === row.code) ? null : UNTRUSTED_PASSKEY;
});

const DEVICE_KEY = /^[0-9a-f]{64}$/u;
const DEVICE_SIGNATURE = /^[0-9a-f]{128}$/u;

/** Whether `answer` is the Ed25519 signature of its own Device key over `input`, both as lowercase hex. */
export function deviceAnswers(answer: { readonly key: string; readonly signature: string }, input: Uint8Array) {
  if (!DEVICE_KEY.test(answer.key) || !DEVICE_SIGNATURE.test(answer.signature)) return false;
  const key = createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(answer.key, "hex").toString("base64url") }, format: "jwk" });
  try {
    return verify(null, input, key, Buffer.from(answer.signature, "hex"));
  } catch {
    return false;
  }
}

export const UNTRUSTED_DEVICE = "Your servers don't trust this device. Run ployz login and approve it with your passkey.";
export const UNREACHED_DEVICE = "Couldn't reach your servers to check this device. Try again.";

/** Why Device `key` can't approve in the Organization, or null when a Server that answers trusts it. */
export const deviceRefusal = Effect.fn("Passkeys.deviceRefusal")(function* (organizationId: string, key: string) {
  const code = deviceCode(key);
  const trust = yield* PasskeyTrust;
  const entry = yield* trust.entry(organizationId);
  if (entry?.devices.includes(code) === true) return null;
  const servers = yield* trust.trusted(organizationId);
  if (servers === null || (servers.length > 0 && servers.every(({ keys }) => keys === null))) return UNREACHED_DEVICE;
  return servers.some(({ keys }) => keys?.devices.some((device) => deviceCode(device) === code) === true) ? null : UNTRUSTED_DEVICE;
});
