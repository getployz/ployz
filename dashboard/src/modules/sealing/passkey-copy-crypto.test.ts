import { Chacha20Poly1305 } from "@hpke/chacha20poly1305";
import { CipherSuite } from "@hpke/core";
import { DhkemX25519HkdfSha256, HkdfSha256 } from "@hpke/dhkem-x25519";
import { describe, expect, it } from "vitest";
import { fromBase64, toBase64 } from "#/lib/bytes";
import { CopyUnopenable } from "./seal-error";
import { openCopy, recoveryKeyPair, sealToServer } from "./passkey-copy-crypto";

const suite = new CipherSuite({ kem: new DhkemX25519HkdfSha256(), kdf: new HkdfSha256(), aead: new Chacha20Poly1305() });
const encoder = new TextEncoder();

const sealingKeyPair = async () => {
  const pair = await suite.kem.generateKeyPair();
  return {
    privateKey: pair.privateKey,
    key: new Uint8Array(await suite.kem.serializePrivateKey(pair.privateKey)),
    publicKey: toBase64(new Uint8Array(await suite.kem.serializePublicKey(pair.publicKey))),
  };
};

const sealCopy = async (key: Uint8Array<ArrayBuffer>, recipient: string, aad: string) => {
  const recipientPublicKey = await suite.kem.deserializePublicKey(fromBase64(recipient));
  const { enc, ct } = await suite.seal({ recipientPublicKey, info: encoder.encode("ployz-passkey-copy/v1") }, key, fromBase64(aad));
  return toBase64(new Uint8Array([...new Uint8Array(enc), ...new Uint8Array(ct)]));
};

describe("passkey copy", () => {
  it("opens the Sealing Key a Server sealed to the passkey's recovery key", async () => {
    const sealing = await sealingKeyPair();
    const prf = crypto.getRandomValues(new Uint8Array(32));
    const sealed = await sealCopy(sealing.key, (await recoveryKeyPair(prf)).recipient, sealing.publicKey);

    const again = await recoveryKeyPair(new Uint8Array(prf));

    expect(await openCopy(sealed, again.keyPair, sealing.publicKey)).toEqual(sealing.key);
  });

  it("refuses a copy that holds a key other than the one awaited", async () => {
    const awaited = await sealingKeyPair();
    const other = await sealingKeyPair();
    const { keyPair, recipient } = await recoveryKeyPair(crypto.getRandomValues(new Uint8Array(32)));
    const sealed = await sealCopy(other.key, recipient, awaited.publicKey);

    await expect(openCopy(sealed, keyPair, awaited.publicKey)).rejects.toBeInstanceOf(CopyUnopenable);
  });

  it("hands the key to the awaiting Server, bound to the key it awaits", async () => {
    const sealing = await sealingKeyPair();
    const server = await suite.kem.generateKeyPair();
    const wireguardKey = [...new Uint8Array(await suite.kem.serializePublicKey(server.publicKey))];

    const blob = fromBase64(await sealToServer(sealing.key, wireguardKey, sealing.publicKey));
    const params = { recipientKey: server, enc: blob.slice(0, 32), info: encoder.encode("ployz-passkey-recover/v1") };

    expect(new Uint8Array(await suite.open(params, blob.slice(32), fromBase64(sealing.publicKey)))).toEqual(sealing.key);
    await expect(suite.open(params, blob.slice(32), fromBase64((await sealingKeyPair()).publicKey))).rejects.toThrow();
  });

  it.each([
    ["an empty answer", new Uint8Array(0)],
    ["a short answer", new Uint8Array(16).fill(7)],
    ["all zeros", new Uint8Array(32)],
  ])("never derives a recovery key from %s, which anyone could compute", async (_, prf) => {
    await expect(recoveryKeyPair(prf)).rejects.toBeInstanceOf(CopyUnopenable);
  });
});
