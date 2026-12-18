import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { SignedStep } from "#/lib/signed-schema";
import { MaximumBytes } from "#/modules/operations/cli-wire";
import { OrganizationSlugInput } from "#/server/tanstack";

export const SignedJson = Schema.fromJsonString(SignedStep);

const Environment = Schema.Struct({ project: Schema.NullOr(Schema.String), environment: Schema.NullOr(Schema.String) });

export const EnvironmentInput = Schema.Struct({ ...OrganizationSlugInput.fields, environment: Environment });

const ServerName = Schema.NonEmptyString.check(Schema.isMaxLength(63));
export const VolumeInput = Schema.Struct({ ...EnvironmentInput.fields, volumeId: Schema.NonEmptyString });
export const OnServer = Schema.Struct({ ...VolumeInput.fields, server: ServerName });
export const AddMirrorInput = Schema.Struct({ ...VolumeInput.fields, to: ServerName });

/** The drawer's confirmed size: set on the Server that writes the Volume, then recorded in the Store. */
export const ResizeVolumeInput = Schema.Struct({ ...VolumeInput.fields, maximumBytes: MaximumBytes });

export const RunRestoreInput = Schema.Struct({
  ...EnvironmentInput.fields,
  volumeId: Schema.NonEmptyString,
  server: rustMachineIdSchema,
  guid: Schema.NonEmptyString.check(Schema.isMaxLength(64)),
  approval: SignedJson,
});
