import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";

const Text = Schema.String.check(Schema.isMaxLength(16_000));
const Assertion = Schema.Struct({ credential_id: Text, authenticator_data: Text, client_data_json: Text, signature: Text });

export const SignedStep: Schema.Codec<Signed> = Schema.Struct({
  body: Text,
  signatures: Schema.mutable(Schema.Array(Schema.Struct({ key: Text, signature: Text }))),
  proposal: Schema.optionalKey(Schema.suspend((): Schema.Codec<Signed> => SignedStep)),
  assertions: Schema.optionalKey(Schema.mutable(Schema.Array(Assertion))),
  session: Schema.optionalKey(Schema.suspend((): Schema.Codec<Signed> => SignedStep)),
});
