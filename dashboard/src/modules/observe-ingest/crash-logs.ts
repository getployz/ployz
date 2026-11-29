import { Option, Schema } from "effect";

export const CRASH_EVENT_NAME = "ployz.container.exit";
export const HEALTH_EVENT_NAME = "ployz.container.health";
export const HEALTH_CHANGES = ["healthy", "failing", "unhealthy"] as const;
export type HealthChange = (typeof HEALTH_CHANGES)[number];
export const MAX_CRASH_RECORDS = 1000;

const MAX_DATE_MS = 8.64e15;
const Text = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(256));

// OTLP/JSON writes an int64 as a decimal string, and proto3 JSON readers also take a number.
const Int64 = Schema.Union([Schema.String, Schema.Finite]);

const Value = Schema.Struct({
  stringValue: Schema.optionalKey(Schema.String),
  intValue: Schema.optionalKey(Int64),
  boolValue: Schema.optionalKey(Schema.Boolean),
});

const LogRecord = Schema.Struct({
  timeUnixNano: Schema.optionalKey(Int64),
  observedTimeUnixNano: Schema.optionalKey(Int64),
  attributes: Schema.optionalKey(Schema.Array(Schema.Struct({ key: Schema.String, value: Schema.optionalKey(Value) }))),
});

const Envelope = Schema.fromJsonString(Schema.Struct({
  resourceLogs: Schema.optionalKey(Schema.Array(Schema.Struct({
    scopeLogs: Schema.optionalKey(Schema.Array(Schema.Struct({ logRecords: Schema.optionalKey(Schema.Array(LogRecord)) }))),
  }))),
}));

const decodeEnvelope = Schema.decodeUnknownOption(Envelope);
const decodeText = Schema.decodeUnknownOption(Text);

/** One container exit a Machine reported, as Cloud keeps it. `eventId` is the Machine's `<container id>:<ts>`. */
export type CrashEventInput = {
  readonly eventId: string;
  readonly serviceId: string;
  readonly serviceName: string;
  readonly replica: string;
  readonly containerId: string;
  readonly deploymentId: string | null;
  readonly exitCode: number | null;
  readonly oom: boolean;
  readonly occurredAt: Date;
};

/** A change of one container's healthcheck result a Machine reported. `eventId` is the Machine's `<container id>:<ts>`. */
export type HealthEventInput = {
  readonly eventId: string;
  readonly serviceId: string;
  readonly serviceName: string;
  readonly replica: string;
  readonly containerId: string;
  readonly deploymentId: string | null;
  readonly health: HealthChange;
  readonly occurredAt: Date;
};

const nanosToMs = (nanos: typeof Int64.Type | undefined): Option.Option<number> => {
  const digits = String(nanos);
  if (!/^[1-9]\d{0,24}$/.test(digits)) return Option.none();
  const ms = BigInt(digits) / 1_000_000n;
  return ms <= BigInt(MAX_DATE_MS) ? Option.some(Number(ms)) : Option.none();
};

const exitCodeOf = (value: typeof Value.Type | undefined): Option.Option<number | null> => {
  if (value?.intValue === undefined) return Option.some(null);
  const digits = String(value.intValue);
  return /^-?\d{1,15}$/.test(digits) ? Option.some(Number(digits)) : Option.none();
};

type Attributes = Map<string, typeof Value.Type | undefined>;

const attributesOf = (record: typeof LogRecord.Type): Attributes =>
  new Map(record.attributes?.map(({ key, value }) => [key, value]));

/** What every container event names, or none when the record lacks any of it. */
const containerOf = (record: typeof LogRecord.Type, attributes: Attributes) => {
  const text = (key: string) => Option.flatMap(Option.fromNullishOr(attributes.get(key)?.stringValue), decodeText);
  const eventId = text("ployz.event.id");
  const namespace = text("ployz.namespace");
  const service = text("ployz.service.name");
  const serviceId = text("ployz.service.id");
  const containerId = text("container.id");
  const replica = attributes.get("ployz.replica")?.stringValue;
  const deployment = attributes.get("ployz.deployment.id")?.stringValue;
  const at = Option.orElse(nanosToMs(record.timeUnixNano), () => nanosToMs(record.observedTimeUnixNano));
  if (
    Option.isNone(eventId) || Option.isNone(namespace) || Option.isNone(service) || Option.isNone(serviceId) || Option.isNone(containerId)
    || Option.isNone(at) || replica === undefined || replica.length > 256
  ) return Option.none();
  return Option.some({
    eventId: eventId.value,
    serviceId: serviceId.value,
    serviceName: `${namespace.value}/${service.value}`,
    replica,
    containerId: containerId.value,
    deploymentId: deployment === undefined || deployment.length === 0 || deployment.length > 256 ? null : deployment,
    occurredAt: new Date(at.value),
  });
};

const crashEvent = (record: typeof LogRecord.Type): Option.Option<CrashEventInput> => {
  const attributes = attributesOf(record);
  if (attributes.get("event.name")?.stringValue !== CRASH_EVENT_NAME) return Option.none();
  const container = containerOf(record, attributes);
  const oom = attributes.get("ployz.exit.oom")?.boolValue;
  const exitCode = exitCodeOf(attributes.get("ployz.exit.code"));
  if (Option.isNone(container) || Option.isNone(exitCode) || oom === undefined) return Option.none();
  if (!oom && exitCode.value === 0) return Option.none();
  return Option.some({ ...container.value, exitCode: exitCode.value, oom });
};

const isHealthChange = (value: string | undefined): value is HealthChange => HEALTH_CHANGES.some((change) => change === value);

const healthEvent = (record: typeof LogRecord.Type): Option.Option<HealthEventInput> => {
  const attributes = attributesOf(record);
  if (attributes.get("event.name")?.stringValue !== HEALTH_EVENT_NAME) return Option.none();
  const container = containerOf(record, attributes);
  const health = attributes.get("ployz.health")?.stringValue;
  if (Option.isNone(container) || !isHealthChange(health)) return Option.none();
  return Option.some({ ...container.value, health });
};

const logRecordsOf = (json: string): ReadonlyArray<typeof LogRecord.Type> => {
  const envelope = decodeEnvelope(json);
  if (Option.isNone(envelope)) return [];
  return (envelope.value.resourceLogs ?? [])
    .flatMap((resource) => resource.scopeLogs ?? [])
    .flatMap((scope) => scope.logRecords ?? []);
};

/**
 * The container exits and health changes an OTLP/JSON logs body reports, at most `MAX_CRASH_RECORDS` of each. A record
 * that is neither, or lacks what one needs, is skipped rather than failing the body, since the same body goes on to the
 * Collector. Text that is not OTLP logs has none.
 */
export function containerEventsOf(json: string) {
  const records = logRecordsOf(json);
  return {
    crashes: records.flatMap((record) => Option.toArray(crashEvent(record))).slice(0, MAX_CRASH_RECORDS),
    health: records.flatMap((record) => Option.toArray(healthEvent(record))).slice(0, MAX_CRASH_RECORDS),
  };
}

export const crashEventsOf = (json: string): ReadonlyArray<CrashEventInput> => containerEventsOf(json).crashes;
