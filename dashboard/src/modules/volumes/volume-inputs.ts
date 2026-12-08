import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { OrganizationSlugInput } from "#/server/tanstack";

const Text = Schema.String.check(Schema.isMaxLength(16_000));
const Assertion = Schema.Struct({ credential_id: Text, authenticator_data: Text, client_data_json: Text, signature: Text });

const SignedStep: Schema.Codec<Signed> = Schema.Struct({
  body: Text,
  signatures: Schema.mutable(Schema.Array(Schema.Struct({ key: Text, signature: Text }))),
  proposal: Schema.optionalKey(Schema.suspend((): Schema.Codec<Signed> => SignedStep)),
  assertions: Schema.optionalKey(Schema.mutable(Schema.Array(Assertion))),
  session: Schema.optionalKey(Schema.suspend((): Schema.Codec<Signed> => SignedStep)),
});

export const SignedJson = Schema.fromJsonString(SignedStep);

const Environment = Schema.Struct({ project: Schema.NullOr(Schema.String), environment: Schema.NullOr(Schema.String) });

export const EnvironmentInput = Schema.Struct({ ...OrganizationSlugInput.fields, environment: Environment });

export const RunRestoreInput = Schema.Struct({
  ...EnvironmentInput.fields,
  volumeId: Schema.NonEmptyString,
  server: rustMachineIdSchema,
  guid: Schema.NonEmptyString.check(Schema.isMaxLength(64)),
  approval: SignedJson,
});
