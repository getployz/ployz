import { describe, expect, it } from "vitest";
import { prfBytes } from "./prf-bytes";

const BYTES = Uint8Array.from({ length: 32 }, (_, index) => index * 7);

describe("prfBytes", () => {
  it.each([
    ["an ArrayBuffer", BYTES.slice().buffer],
    ["a Uint8Array", BYTES.slice()],
    ["a view into a larger buffer", new Uint8Array([9, ...BYTES, 9]).subarray(1, 33)],
    ["a DataView", new DataView(BYTES.slice().buffer)],
    ["a base64url string", btoa(String.fromCharCode(...BYTES)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")],
  ])("reads %s as the same bytes WebCrypto takes", async (_, result) => {
    const bytes = prfBytes(result);
    if (bytes === null) throw new Error("no bytes");
    expect(bytes).toEqual(BYTES);
    await expect(crypto.subtle.digest("SHA-256", bytes)).resolves.toBeInstanceOf(ArrayBuffer);
  });

  it.each([undefined, "not base64url!"])("has no result for %s", (result) => {
    expect(prfBytes(result)).toBeNull();
  });
});
