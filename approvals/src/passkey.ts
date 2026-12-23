import type { Passkey, Signed } from "@ployz/sdk";
import { bundleChallenge, installKey, passkeyCheckCode } from "@ployz/sdk/authority";
import { toBase64Url } from "./bytes.ts";
import { SETTINGS } from "./settings.ts";

/** `bundle`, which this page built, answered by a passkey made on this page's domain. */
export async function sign(bundle: string): Promise<Signed> {
  const credential = await navigator.credentials.get({ publicKey: {
    challenge: bundleChallenge(bundle), rpId: SETTINGS.domain, userVerification: "required", timeout: 120_000,
  } });
  if (!(credential instanceof PublicKeyCredential) || !(credential.response instanceof AuthenticatorAssertionResponse)) {
    throw new Error("Your passkey didn't answer.");
  }
  const { authenticatorData, clientDataJSON, signature } = credential.response;
  return {
    body: bundle, signatures: [],
    assertions: [{
      credential_id: toBase64Url(credential.rawId), authenticator_data: toBase64Url(authenticatorData),
      client_data_json: toBase64Url(clientDataJSON), signature: toBase64Url(signature),
    }],
  };
}

const ES256 = -7;
const POINT_BYTES = 65;

/**
 * Make a passkey on this page's domain. `install` is the key as `ployz key add` takes it on a Server, and `code` is what
 * the person reads out to someone who approves it for them.
 */
export async function make(account: string): Promise<{ readonly install: string; readonly code: string }> {
  const credential = await navigator.credentials.create({ publicKey: {
    rp: { id: SETTINGS.domain, name: "Ployz approvals" },
    user: { id: crypto.getRandomValues(new Uint8Array(16)), name: account, displayName: account },
    challenge: crypto.getRandomValues(new Uint8Array(32)),
    pubKeyCredParams: [{ type: "public-key", alg: ES256 }],
    authenticatorSelection: { residentKey: "required", userVerification: "required" },
  } });
  if (!(credential instanceof PublicKeyCredential) || !(credential.response instanceof AuthenticatorAttestationResponse)) {
    throw new Error("Your browser didn't make a passkey.");
  }
  const spki = credential.response.getPublicKey();
  if (spki === null) throw new Error("Your browser didn't show the new passkey's key. Try another browser.");
  const passkey: Passkey = {
    credential_id: toBase64Url(credential.rawId),
    public_key: { algorithm: "es256", key: toBase64Url(new Uint8Array(spki).slice(-POINT_BYTES)) },
    account, relying_party: { id: SETTINGS.domain, origin: `${location.origin}/` },
  };
  return { install: installKey(passkey), code: passkeyCheckCode(passkey.public_key) };
}
