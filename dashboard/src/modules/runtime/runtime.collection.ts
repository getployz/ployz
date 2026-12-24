/** @data-source runtime: SSE runtime rows */
import { cachedByCollectionScope, getDbClient, type CollectionScope } from "#/collections/scope";
import { BasicIndex, collectionOptions } from "@tanstack/react-db";
import { Option, Schema } from "effect";

/**
 * Why Cloud can't watch the Cluster. A Server that answers says why it can't be used, so it isn't read as gone:
 * `older_relay` speaks a management protocol the relay can't reach, `predates_sealing` runs a Ployz older than the
 * Sealing Key, and `awaits_key` holds no Sealing Key yet.
 */
export const unreachableReasonSchema = Schema.Literals(["cluster_unreachable", "older_relay", "predates_sealing", "awaits_key"]);

export type UnreachableReason = typeof unreachableReasonSchema.Type;

/**
 * Where Cloud's one runtime rows stream for the Organization stands. `reconnecting` keeps the rows it last had;
 * `needs_upgrade` is an entry Server whose Ployz lacks the runtime rows route.
 */
export const runtimeHubStatusSchema = Schema.Union([
  Schema.Struct({ status: Schema.Literals(["connecting", "live", "reconnecting", "needs_upgrade", "no_connection"]) }),
  Schema.Struct({ status: Schema.Literal("unreachable"), reason: unreachableReasonSchema }),
]);

export type RuntimeHubStatus = typeof runtimeHubStatusSchema.Type;

/**
 * How the runtime views read the stream: `observed` while live, `unavailable` while the rows shown are the last ones
 * Cloud had.
 */
export type RuntimeLensStatus = "connecting" | "observed" | "unavailable" | "unreachable" | "needs_upgrade" | "no_connection";

export function lensStatusOf(status: RuntimeHubStatus): RuntimeLensStatus {
  switch (status.status) {
    case "live": return "observed";
    case "reconnecting": return "unavailable";
    default: return status.status;
  }
}

const NonnegativeInt = Schema.Int.check(Schema.isGreaterThanOrEqualTo(0));

export const runtimeContainerStateSchema = Schema.Struct({
  state: Schema.String,
  health: Schema.optionalKey(Schema.String),
  code: Schema.optionalKey(Schema.Int),
  /** On an exited run its Server stopped on request, so its code is no crash. */
  stopped: Schema.optionalKey(Schema.Literal(true)),
  /** On a running copy that gets no requests, as after a restart that didn't finish. */
  unrouted: Schema.optionalKey(Schema.Literal(true)),
});

/** Direct container evidence, without historical specs or inferred Service state. */
export const runtimeContainerRecordSchema = Schema.Struct({
  id: Schema.String,
  displayName: Schema.String,
  machineId: Schema.String,
  namespace: Schema.String,
  kind: Schema.String,
  runtime: Schema.optionalKey(runtimeContainerStateSchema),
  /** Present only on a Global Service's containers: one runs on every Server. */
  global: Schema.optionalKey(Schema.Literal(true)),
  /** Docker's log driver, as the daemon reported it. `local` is a 0.3 container whose logs never reach Cloud. */
  logDriver: Schema.optionalKey(Schema.String),
});

export type RuntimeContainerRecord = typeof runtimeContainerRecordSchema.Type;

/** A Container row: its evidence, the Service it belongs to, and the hostnames it publishes through ingress. */
export const runtimeContainerRowSchema = Schema.Struct({
  ...runtimeContainerRecordSchema.fields,
  /** The Service's `namespace/name`. */
  identity: Schema.String,
  serviceId: Schema.String,
  /** Docker's creation time in nanoseconds, which orders a Service's Containers. */
  createdAt: Schema.Number,
  published: Schema.Array(Schema.String),
});

export type RuntimeContainerRow = typeof runtimeContainerRowSchema.Type;

export const runtimeSealingSchema = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("held"), public_key: Schema.String }),
  Schema.Struct({ kind: Schema.Literal("needs_access") }),
  Schema.Struct({ kind: Schema.Literal("awaits_recovery"), public_key: Schema.String }),
]);

/** What a Server reads of its host's OS setup; each null fact went unread. Ployz never changes them. */
export const hostPostureSchema = Schema.Struct({
  memoryTotalBytes: Schema.NullOr(Schema.Number),
  swapTotalBytes: Schema.NullOr(Schema.Number),
  swapFreeBytes: Schema.NullOr(Schema.Number),
  rebootRequired: Schema.NullOr(Schema.Boolean),
  automaticUpdates: Schema.NullOr(Schema.Boolean),
  sshPasswordAuth: Schema.NullOr(Schema.Boolean),
  publicListeners: Schema.NullOr(Schema.Array(Schema.Struct({ protocol: Schema.String, port: Schema.Number }))),
});

export type HostPosture = typeof hostPostureSchema.Type;

/** A Machine row as the entry reports it. `membership` is an open Runtime value; `serverStatus` reads it. */
export const runtimeMachineRowSchema = Schema.Struct({
  id: Schema.String,
  name: Schema.String,
  /** The Machine Subnet, which orders Servers by when they joined. */
  subnet: Schema.NullOr(Schema.String),
  /** When the join that admitted it was approved, in milliseconds; null for the founder and a Server whose record keeps none. */
  joinedAt: Schema.NullOr(Schema.Number),
  publicIp: Schema.NullOr(Schema.String),
  acceptsIngress: Schema.Boolean,
  endpoints: Schema.Array(Schema.String),
  /** Server Policy as observed; Cloud keeps no desired copy. */
  acceptsBuilds: Schema.Boolean,
  acceptsServices: Schema.Boolean,
  /** Explicit build concurrency; null means automatic. */
  buildConcurrency: Schema.NullOr(Schema.Number),
  region: Schema.NullOr(Schema.String),
  labels: Schema.Record(Schema.String, Schema.String),
  /** The build concurrency the Server enforces: the explicit value or the automatic one. */
  effectiveBuildConcurrency: Schema.Number,
  building: Schema.Boolean,
  /** The Ployz release the Server runs, bare `X.Y.Z`; empty when its record predates the field. */
  daemonVersion: Schema.String,
  /** Every capability the Server's daemon serves; empty when its record predates the field, which claims nothing. */
  capabilities: Schema.Array(Schema.String),
  /** Whether the Server holds its Cluster's Sealing Key; null when unobserved or from an older daemon. */
  sealing: Schema.NullOr(runtimeSealingSchema),
  /** The storage the Server's record publishes; null while unknown, as from an older daemon. */
  storage: Schema.NullOr(Schema.Literals(["stateless", "ready", "pool"])),
  degraded: Schema.NullOr(Schema.Struct({ subsystem: Schema.Literals(["storage"]), sinceMs: Schema.Number })),
  /** Null before the Server's first reading and from an older daemon. */
  hostPosture: Schema.NullOr(hostPostureSchema),
  membership: Schema.String,
  /** Whether the entry heard from this Server's daemon; null before it probed it. */
  heard: Schema.NullOr(Schema.Literals(["answered", "unanswered"])),
});

export type RuntimeMachineRow = typeof runtimeMachineRowSchema.Type;

/** A Server as the runtime views show it: its row, with what the other rows say about it. */
export type RuntimeMachineRecord = RuntimeMachineRow & {
  /** The entry probed this Server's daemon and got no answer, though gossip may read it up. */
  readonly unanswered: boolean;
  readonly observedContainerCount: number;
  readonly observedAt: string;
};

/** A Service grouped from its Container rows. `identity` and `serviceId` keep their distinct Engine meanings. */
export type RuntimeServiceRecord = {
  readonly id: string;
  readonly identity: string;
  readonly serviceId: string;
  readonly containers: readonly RuntimeContainerRecord[];
  readonly hookContainers: readonly RuntimeContainerRecord[];
};

/**
 * A managed Volume's copy on one Machine, in the Engine's words: `switching` is a root a run holds or left read-only, and
 * a `slot`'s `slotRole` says whether its Machine holds it as a mirror or as the old copy a move left. `boundBytes` is
 * the bound it holds there.
 */
export const runtimeVolumeCopySchema = Schema.Struct({
  machineId: Schema.String,
  name: Schema.String,
  role: Schema.Literals(["writer", "slot", "switching"]),
  slotRole: Schema.NullOr(Schema.Literals(["mirror", "old_copy"])),
  boundBytes: Schema.NullOr(Schema.Number),
});
export type RuntimeVolumeCopy = typeof runtimeVolumeCopySchema.Type;

/** Certificate evidence stays in the Engine's own vocabulary: it does not establish a Route or serving binding. */
export const runtimeCertificateRecordSchema = Schema.Struct({
  hostname: Schema.String,
  status: Schema.String,
  lastError: Schema.NullOr(Schema.String),
  backoff: Schema.NullOr(
    Schema.Struct({
      failureKind: Schema.String,
      nextAttemptAt: Schema.String,
      failures: NonnegativeInt,
    }),
  ),
  viaProxy: Schema.Boolean,
});

export type RuntimeCertificateRecord = typeof runtimeCertificateRecordSchema.Type;

/** Incomplete IDs are evidence of an incomplete observation, never deletion. */
export type RuntimeIncompleteIds = {
  readonly machines: readonly string[];
  readonly containers: readonly string[];
  readonly volumes: readonly { readonly machineId: string; readonly name: string }[];
  readonly certificates: readonly string[];
};

/** Machines or containers went unread, so what the observation shows may be missing things. */
export const isIncompleteObservation = (ids: RuntimeIncompleteIds) =>
  ids.machines.length > 0 || ids.containers.length > 0;

/**
 * One kind's row, keyed `kind:key`. `incomplete` marks a key whose replicated row exists but doesn't decode: `row` is
 * the last good one, null when there was none.
 */
const keyed = <K extends string, S extends Schema.Top>(kind: K, row: S) => Schema.Struct({
  kind: Schema.Literal(kind),
  key: Schema.String,
  incomplete: Schema.Boolean,
  row: Schema.NullOr(row),
});

export const runtimeRowSchema = Schema.Union([
  keyed("machine", runtimeMachineRowSchema),
  keyed("container", runtimeContainerRowSchema),
  keyed("volume", runtimeVolumeCopySchema),
  keyed("certificate", runtimeCertificateRecordSchema),
]);

export type RuntimeRow = typeof runtimeRowSchema.Type;
export type RuntimeRowKind = RuntimeRow["kind"];

const statusRowSchema = Schema.Struct({
  kind: Schema.Literal("status"),
  key: Schema.Literal("status"),
  status: runtimeHubStatusSchema,
  /** When the entry applied the newest change the rows hold; kept while reconnecting, null before any. */
  at: Schema.NullOr(Schema.String),
});

export type RuntimeStatusRow = typeof statusRowSchema.Type;
export type RuntimeCollectionRow = RuntimeRow | RuntimeStatusRow;

export const runtimeRowKey = (row: { readonly kind: string; readonly key: string }) =>
  row.kind === "status" ? "status" : `${row.kind}:${row.key}`;

const putOpSchema = Schema.Union([
  Schema.Struct({ op: Schema.Literal("put"), kind: Schema.Literal("machine"), key: Schema.String, row: runtimeMachineRowSchema }),
  Schema.Struct({ op: Schema.Literal("put"), kind: Schema.Literal("container"), key: Schema.String, row: runtimeContainerRowSchema }),
  Schema.Struct({ op: Schema.Literal("put"), kind: Schema.Literal("volume"), key: Schema.String, row: runtimeVolumeCopySchema }),
  Schema.Struct({ op: Schema.Literal("put"), kind: Schema.Literal("certificate"), key: Schema.String, row: runtimeCertificateRecordSchema }),
]);
const rowKindSchema = Schema.Literals(["machine", "container", "volume", "certificate"]);

/** One change to the browser's rows: as the entry's row ops, each row in its browser projection. */
export const runtimeRowOpSchema = Schema.Union([
  putOpSchema,
  Schema.Struct({ op: Schema.Literals(["del", "incomplete"]), kind: rowKindSchema, key: Schema.String }),
]);

export type RuntimeRowOp = typeof runtimeRowOpSchema.Type;

/** What the runtime events stream sends, by event name. A snapshot's rows land at the `ready` after them. */
export const runtimeEventSchemas = {
  "runtime.snapshot": Schema.Struct({ rows: Schema.Array(runtimeRowSchema), at: Schema.NullOr(Schema.String) }),
  "runtime.ready": Schema.Struct({}),
  "runtime.rows": Schema.Struct({ ops: Schema.Array(runtimeRowOpSchema), at: Schema.NullOr(Schema.String) }),
  "runtime.status": runtimeHubStatusSchema,
} as const;

export type RuntimeEventName = keyof typeof runtimeEventSchemas;
export type RuntimeEvent = { [N in RuntimeEventName]: { readonly name: N; readonly data: typeof runtimeEventSchemas[N]["Type"] } }[RuntimeEventName];

/** An initial hub snapshot handed from SSR so runtime pages render without a connecting flash. */
export type RuntimeSnapshot = {
  readonly status: RuntimeHubStatus;
  readonly rows: readonly RuntimeRow[];
  readonly at: string | null;
};

/** Whether a status says Cloud has no Cluster rows to show, so the rows it held must go. */
export const clearsRows = (status: RuntimeHubStatus) =>
  status.status === "no_connection" || status.status === "unreachable" || status.status === "needs_upgrade";

function sameHubStatus(a: RuntimeHubStatus, b: RuntimeHubStatus): boolean {
  if (a.status !== b.status) return false;
  if (a.status === "unreachable" && b.status === "unreachable") return a.reason === b.reason;
  return true;
}

const LOST = new Error("Live status dropped. Showing what Ployz Cloud last saw.");

type SyncControls = Parameters<NonNullable<Parameters<typeof collectionOptions<RuntimeCollectionRow, string>>[0]["sync"]>["sync"]>[0];

function createRuntimeRows(organizationSlug: string, scope: CollectionScope) {
  const client = getDbClient(scope.queryClient);
  let controls: SyncControls | null = null;
  let ready = false;
  let snapshot: { rows: RuntimeRow[]; at: string | null } | null = null;
  const collection = client.collection(collectionOptions<RuntimeCollectionRow, string>({
    id: `runtime:${scope.sessionId}:${scope.userId}:${organizationSlug}`,
    getKey: runtimeRowKey,
    startSync: true,
    // The rows live as long as the page, which streams into them whether or not a view reads them now.
    gcTime: 0,
    autoIndex: "eager",
    defaultIndexType: BasicIndex,
    sync: {
      sync: (params) => {
        controls = params;
        return () => {
          controls = null;
          ready = false;
        };
      },
    },
  }));

  const statusRow = (): RuntimeStatusRow => {
    const current = collection.get("status");
    return current?.kind === "status"
      ? { kind: "status", key: "status", status: current.status, at: current.at }
      : { kind: "status", key: "status", status: { status: "connecting" }, at: null };
  };
  /** One sync transaction's writes, which read the rows as the transaction has left them so far. */
  const transaction = (sync: SyncControls, options?: { snapshot?: boolean }) => {
    const written = new Map<string, RuntimeCollectionRow | null>();
    const current = (key: string) => (written.has(key) ? written.get(key) ?? undefined : options?.snapshot ? undefined : collection.get(key));
    sync.begin(options);
    const put = (value: RuntimeCollectionRow) => {
      const key = runtimeRowKey(value);
      sync.write({ type: current(key) === undefined ? "insert" : "update", value });
      written.set(key, value);
    };
    return {
      current,
      put,
      apply(op: RuntimeRowOp) {
        const key = runtimeRowKey(op);
        const held = current(key);
        switch (op.op) {
          case "put":
            // SAFETY: a put's kind tags its row, as the op schema pairs them.
            put({ kind: op.kind, key: op.key, incomplete: false, row: op.row } as RuntimeRow);
            return;
          case "del":
            if (held === undefined) return;
            sync.write({ type: "delete", key });
            written.set(key, null);
            return;
          case "incomplete":
            // SAFETY: the row held under this key has the op's kind.
            put((held === undefined ? { kind: op.kind, key: op.key, incomplete: true, row: null } : { ...held, incomplete: true }) as RuntimeRow);
        }
      },
    };
  };
  const replaceAll = (sync: SyncControls, rows: readonly RuntimeCollectionRow[]) => {
    const writes = transaction(sync, { snapshot: true });
    for (const row of rows) writes.put(row);
    sync.commit();
    if (ready) sync.reportHealthy();
    else {
      ready = true;
      sync.markReady();
    }
  };
  const update = (sync: SyncControls, change: (writes: ReturnType<typeof transaction>) => void) => {
    const writes = transaction(sync);
    change(writes);
    sync.commit();
  };

  /**
   * Apply one event of the runtime events stream. A snapshot's rows replace every row at once, at its `ready`, so a
   * reconnect never shows an empty Cluster in between.
   */
  const receive = (event: RuntimeEvent) => {
    const sync = controls;
    if (sync === null) return;
    switch (event.name) {
      case "runtime.snapshot":
        snapshot = { rows: [...(snapshot?.rows ?? []), ...event.data.rows], at: event.data.at };
        return;
      case "runtime.ready": {
        const taken = snapshot ?? { rows: [], at: null };
        snapshot = null;
        replaceAll(sync, [...taken.rows, { ...statusRow(), at: taken.at }]);
        return;
      }
      case "runtime.rows": {
        const { at, ops } = event.data;
        const current = statusRow();
        const shouldWriteAt = at !== null && current.at !== at;
        if (ops.length === 0 && !shouldWriteAt) return;
        update(sync, (writes) => {
          for (const op of ops) writes.apply(op);
          if (shouldWriteAt) writes.put({ ...current, at });
        });
        return;
      }
      case "runtime.status": {
        if (clearsRows(event.data)) {
          snapshot = null;
          replaceAll(sync, [{ kind: "status", key: "status", status: event.data, at: null }]);
          return;
        }
        const status = event.data;
        const current = statusRow();
        if (sameHubStatus(current.status, status)) return;
        update(sync, (writes) => writes.put({ ...current, status }));
      }
    }
  };

  return {
    collection,
    receive,
    /** Seed from an SSR snapshot only while still in the initial connecting state, so live SSE events are never overwritten. */
    seed: (initial: RuntimeSnapshot) => {
      const sync = controls;
      if (sync === null || ready || statusRow().status.status !== "connecting") return;
      if (clearsRows(initial.status)) {
        replaceAll(sync, [{ kind: "status", key: "status", status: initial.status, at: null }]);
        return;
      }
      replaceAll(sync, [...initial.rows, { kind: "status", key: "status", status: initial.status, at: initial.at }]);
    },
    /** The stream dropped: the rows stay as they were, marked as the last Cloud had, until its next snapshot. */
    lost: () => {
      const sync = controls;
      snapshot = null;
      if (sync === null) return;
      const current = statusRow();
      if (current.status.status === "live" || current.status.status === "connecting") {
        update(sync, (writes) => writes.put({ ...current, status: { status: "reconnecting" } }));
      }
      if (ready) sync.reportError(LOST);
    },
    /** Cloud let go of the Cluster: no Server is left to watch until the stream says otherwise. */
    released: () => receive({ name: "runtime.status", data: { status: "no_connection" } }),
  };
}

export type RuntimeRowsHandle = ReturnType<typeof createRuntimeRows>;

export const getRuntimeRows = cachedByCollectionScope(createRuntimeRows);

/** Decode one named event of the runtime events stream; none when its text doesn't parse. */
export function decodeRuntimeEvent(name: RuntimeEventName, text: string): RuntimeEvent | null {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return null;
  }
  const decoded = Schema.decodeUnknownOption(runtimeEventSchemas[name])(raw);
  // SAFETY: the data was decoded with the schema `name` selects.
  return Option.isSome(decoded) ? ({ name, data: decoded.value } as RuntimeEvent) : null;
}

/** The keys of `kind` whose rows exist but don't decode. */
const incompleteOf = (rows: readonly RuntimeRow[], kind: RuntimeRowKind) => rows.flatMap((row) => row.kind === kind && row.incomplete ? [row.key] : []);

/** What the rows say went unread. A Volume key is `{machine_id}/{name}`. */
export function incompleteIdsOf(rows: readonly RuntimeRow[]): RuntimeIncompleteIds {
  return {
    machines: incompleteOf(rows, "machine"),
    containers: incompleteOf(rows, "container"),
    volumes: incompleteOf(rows, "volume").map((key) => {
      const slash = key.indexOf("/");
      return { machineId: key.slice(0, slash), name: key.slice(slash + 1) };
    }),
    certificates: incompleteOf(rows, "certificate"),
  };
}

/** The decoded rows of one kind. */
export function rowsOf<K extends RuntimeRowKind>(rows: readonly RuntimeCollectionRow[], kind: K) {
  // SAFETY: a row's kind tags its row, as the row schema pairs them.
  return rows.flatMap((row) => row.kind === kind && row.row !== null ? [row.row as NonNullable<Extract<RuntimeRow, { kind: K }>["row"]>] : []);
}

const recordOf = (container: RuntimeContainerRow): RuntimeContainerRecord => {
  const { identity: _identity, serviceId: _serviceId, createdAt: _createdAt, published: _published, ...record } = container;
  return record;
};

/** The Services the Container rows make up, by identity; a Service's id is its newest Container's. */
export function servicesOf(containers: readonly RuntimeContainerRow[]): RuntimeServiceRecord[] {
  const grouped = new Map<string, RuntimeContainerRow[]>();
  for (const container of containers) {
    const members = grouped.get(container.identity);
    if (members) members.push(container);
    else grouped.set(container.identity, [container]);
  }
  return [...grouped].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).map(([identity, members]) => {
    const newest = members.reduce((a, b) => (b.createdAt > a.createdAt || (b.createdAt === a.createdAt && b.id > a.id) ? b : a));
    return {
      id: identity,
      identity,
      serviceId: newest.serviceId,
      containers: members.filter((member) => member.kind === "service_container").map(recordOf),
      hookContainers: members.filter((member) => member.kind !== "service_container").map(recordOf),
    };
  });
}

/** Each Machine row as the views show it, with how many Containers it reports. */
export function machinesOf(machines: readonly RuntimeMachineRow[], containers: readonly RuntimeContainerRow[], observedAt: string): RuntimeMachineRecord[] {
  const counts = new Map<string, number>();
  for (const container of containers) counts.set(container.machineId, (counts.get(container.machineId) ?? 0) + 1);
  return machines.map((machine) => ({
    ...machine,
    unanswered: machine.heard === "unanswered",
    observedContainerCount: counts.get(machine.id) ?? 0,
    observedAt,
  }));
}

/** The hostnames Service containers publish through ingress now. */
export const publishedOf = (containers: readonly RuntimeContainerRow[]) => [...new Set(containers.flatMap((container) => container.published))];
