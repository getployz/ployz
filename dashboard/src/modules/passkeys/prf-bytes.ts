/** A PRF result as a browser or password manager hands it back. Some give a base64url string instead of bytes. */
export type PrfOutput = ArrayBuffer | ArrayBufferView | string | undefined;

/** A PRF output is 32 bytes. A shorter one would derive a key pair anyone can compute. */
export const PRF_BYTES = 32;
const BASE64URL_32 = /^[A-Za-z0-9_-]{43}=?$/;

export function prfBytes(result: PrfOutput): Uint8Array<ArrayBuffer> | null {
  const bytes = asBytes(result);
  return bytes !== null && bytes.length === PRF_BYTES && bytes.some((byte) => byte !== 0) ? bytes : null;
}

function asBytes(result: PrfOutput): Uint8Array<ArrayBuffer> | null {
  if (result === undefined) return null;
  if (result instanceof ArrayBuffer) return new Uint8Array(result.slice(0));
  if (ArrayBuffer.isView(result)) {
    return new Uint8Array(new Uint8Array(result.buffer, result.byteOffset, result.byteLength));
  }
  if (!BASE64URL_32.test(result)) return null;
  const binary = atob(`${result.replace(/=$/, "").replace(/-/g, "+").replace(/_/g, "/")}=`);
  return Uint8Array.from(binary, (character) => character.charCodeAt(0));
}
