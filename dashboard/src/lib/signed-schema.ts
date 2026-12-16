import type { ReceiptProof, Signed } from "@ployz/sdk";
import { Schema } from "effect";

const Text = Schema.String.check(Schema.isMaxLength(16_000));
const Assertion = Schema.Struct({ credential_id: Text, authenticator_data: Text, client_data_json: Text, signature: Text });

/** A Server's receipt as it serializes one: 96 bytes in lowercase hex. Cloud carries it and never reads it. */
export const Receipt: Schema.Codec<ReceiptProof> = Schema.String.check(Schema.isPattern(/^[0-9a-f]{192}$/u));

export const isReceipt = Schema.is(Receipt);

export const SignedStep: Schema.Codec<Signed> = Schema.Struct({
  body: Text,
  signatures: Schema.mutable(Schema.Array(Schema.Struct({ key: Text, signature: Text }))),
  proposal: Schema.optionalKey(Schema.suspend((): Schema.Codec<Signed> => SignedStep)),
  assertions: Schema.optionalKey(Schema.mutable(Schema.Array(Assertion))),
  session: Schema.optionalKey(Schema.suspend((): Schema.Codec<Signed> => SignedStep)),
  witness: Schema.optionalKey(Receipt),
  admission: Schema.optionalKey(Receipt),
});

/**
 * `version` carrying the receipt a Server gave for admitting it, and no other. A Server that admitted none, or answered
 * something that isn't a receipt, leaves it carrying none. Its bundle's witness, if any, stays where it is.
 */
export function withAdmission(version: Signed, admitted: { readonly receipt: ReceiptProof } | null | undefined): Signed {
  const { admission: _, ...plain } = version;
  return admitted != null && isReceipt(admitted.receipt) ? { ...plain, admission: admitted.receipt } : plain;
}
