/** A PRF result as a browser or password manager hands it back. Some give a base64url string instead of bytes. */
export type PrfOutput = ArrayBuffer | ArrayBufferView | string | undefined;

const BASE64URL = /^[A-Za-z0-9_-]+={0,2}$/;

/** A passkey's PRF result as the bytes WebCrypto takes, or `null` when there is none. */
export function prfBytes(result: PrfOutput): Uint8Array<ArrayBuffer> | null {
  if (result === undefined) return null;
  if (result instanceof ArrayBuffer) return new Uint8Array(result.slice(0));
  if (ArrayBuffer.isView(result)) {
    return new Uint8Array(new Uint8Array(result.buffer, result.byteOffset, result.byteLength));
  }
  if (!BASE64URL.test(result)) return null;
  const binary = atob(result.replace(/=+$/, "").replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(binary, (character) => character.charCodeAt(0));
}
