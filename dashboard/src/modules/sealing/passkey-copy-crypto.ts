import { Chacha20Poly1305 } from "@hpke/chacha20poly1305";
import { CipherSuite } from "@hpke/core";
import { DhkemX25519HkdfSha256, HkdfSha256, X25519 } from "@hpke/dhkem-x25519";
import type { CredentialId, MachineId, SealingPublicKey, WireGuardPublicKey } from "@ployz/sdk";
import { recoverBody as recoverStatementBody, recoveryDeclarationBody } from "@ployz/sdk/authority";
import { fromBase64, toBase64 } from "#/lib/bytes";
import { PRF_BYTES } from "#/modules/passkeys/prf-bytes";
import { CopyUnopenable } from "./seal-error";

const encoder = new TextEncoder();
const COPY_INFO = encoder.encode("ployz-passkey-copy/v1");
const RECOVER_INFO = encoder.encode("ployz-passkey-recover/v1");
const ENC_BYTES = 32;
const STATEMENT_SECONDS = 300;

const suite = new CipherSuite({ kem: new DhkemX25519HkdfSha256(), kdf: new HkdfSha256(), aead: new Chacha20Poly1305() });
const x25519 = new X25519(new HkdfSha256());

export async function recoverySalt(organizationId: string, sealingKey: string) {
  return new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(`ployz-sealing-recovery/v1\n${organizationId}\n${sealingKey}`)));
}

export async function recoveryKeyPair(prf: Uint8Array<ArrayBuffer>) {
  if (prf.length !== PRF_BYTES || prf.every((byte) => byte === 0)) throw new CopyUnopenable("This passkey's answer can't hold a copy.");
  const keyPair = await suite.kem.deriveKeyPair(prf);
  return { keyPair, recipient: toBase64(new Uint8Array(await suite.kem.serializePublicKey(keyPair.publicKey))) };
}

const statementWindow = (now: number) => {
  const issued_at = Math.floor(now / 1000);
  return { issued_at, expires_at: issued_at + STATEMENT_SECONDS };
};

export const declarationBody = (credentialId: CredentialId, recipient: string, sealingKey: SealingPublicKey, now = Date.now()) =>
  recoveryDeclarationBody({ holder: { kind: "passkey", credential_id: credentialId }, recipient, sealing_key: sealingKey, ...statementWindow(now) });

export const recoverBody = (machine: MachineId, wireguardKey: WireGuardPublicKey, sealingKey: SealingPublicKey, now = Date.now()) =>
  recoverStatementBody({ machine, wireguard_key: wireguardKey, sealing_key: sealingKey, ...statementWindow(now) });

export async function publicKeyOf(privateKey: Uint8Array<ArrayBuffer>) {
  const key = await x25519.derivePublicKey(await x25519.deserializePrivateKey(privateKey));
  return toBase64(new Uint8Array(await x25519.serializePublicKey(key)));
}

export async function openCopy(copy: string, keyPair: CryptoKeyPair, sealingKey: string) {
  const blob = fromBase64(copy);
  const opened = await suite.open({ recipientKey: keyPair, enc: blob.slice(0, ENC_BYTES), info: COPY_INFO }, blob.slice(ENC_BYTES), fromBase64(sealingKey))
    .catch(() => { throw new CopyUnopenable("This passkey can't open its copy."); });
  const key = new Uint8Array(opened);
  if (await publicKeyOf(key) !== sealingKey) throw new CopyUnopenable("This passkey's copy holds another key.");
  return key;
}

export async function sealToServer(key: Uint8Array<ArrayBuffer>, wireguardKey: readonly number[], sealingKey: string) {
  const recipientPublicKey = await suite.kem.deserializePublicKey(new Uint8Array(wireguardKey));
  const { enc, ct } = await suite.seal({ recipientPublicKey, info: RECOVER_INFO }, key, fromBase64(sealingKey));
  const blob = new Uint8Array(enc.byteLength + ct.byteLength);
  blob.set(new Uint8Array(enc));
  blob.set(new Uint8Array(ct), enc.byteLength);
  return toBase64(blob);
}
