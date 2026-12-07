import type { OperationId } from "@ployz/sdk";

export function freshOperationId() {
  // SAFETY: an OperationId is 32 lowercase hex digits, which a v4 UUID without its dashes is.
  return crypto.randomUUID().replaceAll("-", "") as OperationId;
}
