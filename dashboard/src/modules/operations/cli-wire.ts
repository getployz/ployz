import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { SetUpCloudflareInput } from "#/modules/ingress/doors";
import { dataLossIdentitySchema } from "#/modules/runtime/data-loss-identity";

/** The name the CLI resolved the Server by and showed, which its run keeps. An older CLI sends none. */
const shownName = { server_name: Schema.optional(Schema.String) };

const isSigned = Schema.is(Schema.Struct({ body: Schema.String.check(Schema.isMaxLength(4096)), signatures: Schema.Array(Schema.Unknown).check(Schema.isMaxLength(4)) }));
const deviceApproval = { approval: Schema.optional(Schema.NullOr(Schema.declare<Signed>((value): value is Signed => isSigned(value)))) };

/** `server rm`: the reset's DataLossConfirmation, the Volumes the user accepted losing. */
export const RemoveServer = Schema.Struct({ confirm_data_loss: Schema.Struct({ confirmed: Schema.Array(dataLossIdentitySchema) }), ...shownName, ...deviceApproval });

/** `server forget <server>`: nothing to confirm beyond the approval. */
export const ForgetServer = Schema.Struct({ ...shownName, ...deviceApproval });

export const DrainServer = Schema.Struct(shownName);

/** `server clean --namespace`: nothing to confirm beyond the approval. */
export const CleanNamespace = Schema.Struct({});

export const UpgradeServer = Schema.Struct({ channel: Schema.optional(Schema.String), ...shownName });
/** `server upgrade --all`: at most the Release Channel the person expects. */
export const UpgradeServers = Schema.Struct({ channel: Schema.optional(Schema.String) });

/** `server forget` with no Server: the Organization's slug, as the user typed it. */
export const ForgetServers = Schema.Struct({ organization: Schema.String });
export const ListCloudflareZones = Schema.Struct({ token: SetUpCloudflareInput.fields.token });

export const SetUpCloudflare = Schema.Struct({ token: SetUpCloudflareInput.fields.token, zone: SetUpCloudflareInput.fields.zone });

/** No body, as the CLI sends before a dial fails; `check_holders` once a Server says a key it was handed was cleared. */
/** `entry` asks for one Server to enter the Cluster by, rather than every Server. */
export const ServerAccessAsk = Schema.NullOr(Schema.Struct({ check_holders: Schema.optional(Schema.Boolean), entry: Schema.optional(Schema.Boolean) }));

const VolumeEnvironment = Schema.Struct({ project: Schema.String, environment: Schema.String });

/** A byte count the CLI sends: a positive whole number JSON carries exactly. */
export const MaximumBytes = Schema.Number.check(Schema.isInt(), Schema.isGreaterThan(0), Schema.isLessThanOrEqualTo(Number.MAX_SAFE_INTEGER));

/** `volume set --size` on a deployed Volume: `POST volumes/:id/resize`. */
export const ResizeVolume = Schema.Struct({ environment: VolumeEnvironment, maximum_bytes: MaximumBytes });
