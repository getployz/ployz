import "@tanstack/react-start/server-only";
import { createHash, createPublicKey, verify } from "node:crypto";
import type { PasskeyAssertion, Signed } from "@ployz/sdk";
import { and, eq } from "drizzle-orm";
import { Context, Effect, Option, Schema } from "effect";
import type { PasskeyKey } from "#/modules/passkeys/passkey-key";
import type { Problem } from "#/modules/passkeys/passkey-trouble";
import { entryTrust, relyingPartyOf, trustedPasskeys } from "#/modules/passkeys/passkeys.server";
import { type Purpose, signingInput, statementChallenge } from "#/modules/passkeys/passkey-statement";
import { passkey } from "#/modules/passkeys/tables";
import { readOrganizationSealingKey } from "#/modules/sealing/sealing-key.server";
import { AppConfig } from "#/server/config.server";
import type { DeviceAnswer } from "#/modules/proposals/proposal-decision";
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

export const USER_PRESENT = 0x01;

/** The key a Server stores as a public key Node can verify with. */
const publicKeyOf = (key: PasskeyKey) => {
  const bytes = Buffer.from(key.key, "base64url");
  return key.algorithm === "eddsa"
    ? createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: bytes.toString("base64url") }, format: "jwk" })
    : createPublicKey({ key: { kty: "EC", crv: "P-256", x: bytes.subarray(1, 33).toString("base64url"), y: bytes.subarray(33, 65).toString("base64url") }, format: "jwk" });
};

export function answers(key: PasskeyKey, assertion: PasskeyAssertion, challenge: Uint8Array, rp: { readonly id: string; readonly origin: string }) {
  const clientJson = Buffer.from(assertion.client_data_json, "base64url");
  const client = decodeClientData(clientJson.toString("utf8"));
  if (Option.isNone(client)) return false;
  const { type, challenge: answered, origin, crossOrigin } = client.value;
  if (type !== "webauthn.get" || answered !== Buffer.from(challenge).toString("base64url") || crossOrigin === true || origin !== rp.origin) return false;
  const data = Buffer.from(assertion.authenticator_data, "base64url");
  const flags = data[32];
  if (flags === undefined || !data.subarray(0, 32).equals(createHash("sha256").update(rp.id).digest())) return false;
  if ((flags & USER_PRESENT) === 0) return false;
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

export const NOT_YOUR_PASSKEY = "Use one of your own passkeys, from Security.";
export const UNTRUSTED_PASSKEY = "Your servers don't trust that passkey. Use one they trust.";
export const UNREACHED_PASSKEY = "Couldn't reach your servers to check your passkey. Try again.";

const UNTRUSTED = (message: string): Problem => ({ message, passkey: "untrusted" });
const UNREACHED: Problem = { message: UNREACHED_PASSKEY };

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
  if (row === undefined) return UNTRUSTED(NOT_YOUR_PASSKEY);
  const rp = relyingPartyOf((yield* AppConfig).app.url);
  // SAFETY: the passkey_algorithm check admits only these two names.
  if (!answers({ algorithm: row.algorithm, key: row.publicKey }, assertion, challenge, rp)) return { message: mismatch };
  const trust = yield* PasskeyTrust;
  const entry = yield* trust.entry(organizationId);
  if (entry?.passkeys.includes(row.code) === true) return null;
  const servers = yield* trust.trusted(organizationId);
  if (servers === null) return UNREACHED;
  if (servers.length === 0) return null;
  const answered = servers.flatMap(({ passkeys }) => passkeys ?? []);
  if (servers.every(({ passkeys }) => passkeys === null)) return UNREACHED;
  return answered.some((passkey) => passkey.code === row.code) ? null : UNTRUSTED(UNTRUSTED_PASSKEY);
});

const decodeGrant = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({
  cluster: Schema.String, key: Schema.String, issued_at: Schema.Number, expires_at: Schema.Number,
})));

const ed25519Signs = (key: string, signature: string, input: Uint8Array) => {
  try {
    const publicKey = createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(key, "hex").toString("base64url") }, format: "jwk" });
    return verify(null, input, publicKey, Buffer.from(signature, "hex"));
  } catch {
    return false;
  }
};

export const SESSION_OVER = "The session that approved this ended. Approve it again.";

export const sessionRefusal = Effect.fn("Passkeys.sessionRefusal")(function* (
  organizationId: string,
  userId: string,
  signed: Signed,
  purpose: Purpose,
  mismatch: string,
) {
  const grant = signed.session;
  const terms = grant === undefined ? undefined : Option.getOrUndefined(decodeGrant(grant.body));
  const assertion = grant?.assertions?.[0];
  const [signature] = signed.signatures;
  if (grant === undefined || terms === undefined || assertion === undefined || signature === undefined) return { message: mismatch };
  const cluster = (yield* readOrganizationSealingKey(organizationId))?.publicKey;
  if (cluster === undefined || terms.cluster !== cluster) return { message: mismatch };
  const now = Date.now();
  if (now < terms.issued_at || now > terms.expires_at) return { message: SESSION_OVER };
  if (signature.key !== terms.key || !ed25519Signs(terms.key, signature.signature, signingInput(signed.body, purpose))) return { message: mismatch };
  const challenge = yield* Effect.promise(() => statementChallenge(grant.body, "session"));
  return yield* passkeyRefusal(organizationId, userId, assertion, challenge, mismatch);
});

export function deviceAnswers(answer: DeviceAnswer, input: Uint8Array) {
  try {
    const key = createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: Buffer.from(answer.key, "hex").toString("base64url") }, format: "jwk" });
    return verify(null, input, key, Buffer.from(answer.signature, "hex"));
  } catch {
    return false;
  }
}

export const UNTRUSTED_DEVICE = "Your servers don't trust this device. Run ployz login and approve it with your passkey.";
export const UNREACHED_DEVICE = "Couldn't reach your servers to check this device. Try again.";

export const deviceRefusal = Effect.fn("Passkeys.deviceRefusal")(function* (organizationId: string, key: string) {
  const trust = yield* PasskeyTrust;
  const entry = yield* trust.entry(organizationId);
  if (entry?.deviceKeys.includes(key) === true) return null;
  const servers = yield* trust.trusted(organizationId);
  if (servers === null || (servers.length > 0 && servers.every(({ keys }) => keys === null))) return UNREACHED_DEVICE;
  return servers.some(({ keys }) => keys?.devices.includes(key) === true) ? null : UNTRUSTED_DEVICE;
});
