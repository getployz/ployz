import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { SignedStep } from "#/lib/signed-schema";
import { OrganizationSlugInput } from "#/server/tanstack";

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
