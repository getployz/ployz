import { createHash } from "node:crypto";
import { BASE32 } from "#/lib/base32";

/** The join code shown to the approver must match `ployz_core::authority::join::code`. */
export function joinCode(machineId: string, publicKey: readonly number[], waypostKey: readonly number[]): string {
  const digest = createHash("sha256")
    .update("ployz-join-v2\n")
    .update(machineId, "utf8")
    .update(Uint8Array.from(publicKey))
    .update(Uint8Array.from(waypostKey))
    .digest();
  const bits = BigInt(`0x${digest.subarray(0, 16).toString("hex")}`);
  let code = "";
  for (let index = 1n; index <= 20n; index += 1n) {
    code += BASE32[Number((bits >> (128n - 5n * index)) & 31n)];
  }
  return code;
}
