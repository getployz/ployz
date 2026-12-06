import type { PostedVersion, SavedRule } from "@ployz/sdk";
import { Schema } from "effect";
import type { SignedPick } from "#/modules/deploy-approval/deploy-tap";

const isStatement = Schema.is(Schema.Struct({ body: Schema.String }));
/** A signed version. The Store checks the rest of it: this only keeps what is not one out. */
const signed = Schema.is(Schema.Struct({ statement: Schema.Struct({ body: Schema.String }) }));
const Posted = Schema.declare<PostedVersion>((value): value is PostedVersion => signed(value));
/** A signed rule. The decision checks how it was signed, and the Store the rest. */
const isSaved = Schema.is(Schema.Struct({ rule: Schema.Struct({ body: Schema.String }), prior: Schema.NullOr(Schema.Struct({ rule: Schema.String, generation: Schema.Number })) }));
const Saved = Schema.declare<SavedRule>((value): value is SavedRule => isSaved(value));
const Picked = Schema.declare<SignedPick>((value): value is SignedPick => isStatement(value));

/** A passkey's answer, every part unpadded base64url. The decision checks it against the decider's passkey. */
const Base64url = Schema.String.check(Schema.isMaxLength(16_384), Schema.isPattern(/^[A-Za-z0-9_-]*$/u));
const Assertion = Schema.Struct({ credential_id: Base64url, authenticator_data: Base64url, client_data_json: Base64url, signature: Base64url });

const Versions = Schema.optional(Schema.Array(Posted).check(Schema.isMaxLength(256)));
const Picks = Schema.optional(Schema.Array(Picked).check(Schema.isMaxLength(256)));
const Reject = Schema.Struct({ reject: Schema.Struct({ reason: Schema.optional(Schema.String.check(Schema.isMaxLength(1024))) }) });

/** The dashboard's answer to a proposal: approved with the person's passkey, or denied. */
export const Decision = Schema.Union([
  Schema.Struct({ approve: Schema.Struct({ passkey: Schema.optional(Assertion), versions: Versions, rule: Schema.optional(Saved), selected: Picks }) }),
  Reject,
]);

/** A Device key's signature, both as lowercase hex. The decision checks it against the statement and the Servers. */
const DeviceAnswer = Schema.Struct({
  key: Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/u)),
  signature: Schema.String.check(Schema.isPattern(/^[0-9a-f]{128}$/u)),
});

/** `ployz approval approve`'s approval, as the JSON text it sends: this computer's Device signed it and what it carries. */
export const DeviceApproval = Schema.fromJsonString(Schema.Struct({ device: DeviceAnswer, versions: Versions, rule: Schema.optional(Saved), selected: Picks }));
