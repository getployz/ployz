import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";

const Base64url = Schema.String.check(Schema.isMaxLength(16_384), Schema.isPattern(/^[A-Za-z0-9_-]*$/u));
const Assertion = Schema.Struct({ credential_id: Base64url, authenticator_data: Base64url, client_data_json: Base64url, signature: Base64url });

const Reject = Schema.Struct({ reject: Schema.Struct({ reason: Schema.optional(Schema.String.check(Schema.isMaxLength(1024))) }) });

const isRemoval = Schema.is(Schema.Struct({ body: Schema.String.check(Schema.isMaxLength(4096)), signatures: Schema.Array(Schema.Unknown).check(Schema.isMaxLength(1)), assertions: Schema.optional(Schema.Array(Assertion).check(Schema.isMaxLength(1))) }));
export const Removal = Schema.declare<Signed>((value): value is Signed => isRemoval(value));

const isCopy = Schema.is(Schema.Struct({
  body: Schema.String.check(Schema.isMaxLength(4096)),
  signatures: Schema.Array(Schema.Unknown).check(Schema.isMaxLength(1)),
  proposal: Schema.Struct({ body: Schema.String.check(Schema.isMaxLength(4096)), signatures: Schema.Array(Schema.Unknown).check(Schema.isMaxLength(1)), assertions: Schema.optional(Schema.Array(Assertion).check(Schema.isMaxLength(1))) }),
}));
const isSessionSigned = Schema.is(Schema.Struct({
  body: Schema.String.check(Schema.isMaxLength(4096)),
  signatures: Schema.Array(Schema.Struct({ key: Schema.String, signature: Schema.String })).check(Schema.isMaxLength(1)),
  session: Schema.Struct({ body: Schema.String.check(Schema.isMaxLength(4096)), signatures: Schema.Array(Schema.Unknown).check(Schema.isMaxLength(0)), assertions: Schema.Array(Assertion).check(Schema.isMaxLength(1)) }),
}));
const SessionSigned = Schema.declare<Signed>((value): value is Signed => isSessionSigned(value));

export const RollbackCopy = Schema.declare<Signed>((value): value is Signed => isCopy(value));

export const Decision = Schema.Union([
  Schema.Struct({ approve: Schema.Struct({ passkey: Schema.optional(Assertion), session: Schema.optional(SessionSigned), seen: Schema.optional(Schema.String), removal: Schema.optional(Removal), copy: Schema.optional(RollbackCopy) }) }),
  Reject,
]);

const DeviceAnswer = Schema.Struct({
  key: Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/u)),
  signature: Schema.String.check(Schema.isPattern(/^[0-9a-f]{128}$/u)),
});

export type DeviceAnswer = typeof DeviceAnswer.Type;

export const DeviceApproval = Schema.fromJsonString(Schema.Struct({ device: DeviceAnswer, removal: Schema.optional(Removal) }));
