import { it } from "@effect/vitest";
import type { CloudQuery, LogsAnswer, MachineId } from "@ployz/sdk";
import { Effect } from "effect";
import { describe, expect } from "vitest";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { asTestDouble } from "#/lib/test-double";
import { callCloud, NO_SERVERS_MESSAGE } from "#/modules/agent/call-cloud.server";
import { type Caller, ciGrant, READ_GRANT, type TokenGrant } from "#/modules/identity/actor";
import { OrganizationRuntime, type ScopedRuntimeClientSession } from "#/modules/runtime/organization-runtime.server";
import type { PloyzSession } from "#/modules/runtime/ployz.server";
import { enrollStoreServer, seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";
import { withRows } from "#/test/organization-runtime";

const ORGANIZATION = "00000000-0000-4000-8000-00000000c101";
const STAGING = "00000000-0000-4000-8000-00000000c109";
const MACHINE = "a".repeat(32) as MachineId;

const LOGS: CloudQuery = {
  query: "logs",
  namespace: "shop-production",
  service: "web",
  deployment: null,
  server: null,
  lines: 50,
  since: { secs: 600, nanos: 0 },
};
const TAIL: LogsAnswer = {
  servers: [{ server: "server-1", text: { status: "shown", lines: ["listening on :8080\n"], cut: false, redacted: 0 } }],
  seen: { seen_by: null, observed_at: 1, read_at: 1, age_seconds: 0, from: "server", unanswered: [] },
  notes: [],
};
const member: Caller = { userId: "user-1", organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "session-1" }, role: "owner", support: null, via: "agent" };

const runtime = (opened: ScopedRuntimeClientSession, opens: Array<string>) => Effect.provideService(OrganizationRuntime, withRows({
  cancel: () => Effect.void, attach: () => Effect.void,
  open: (organizationId: string) => Effect.sync(() => {
    opens.push(organizationId);
    return opened;
  }),
}));

/** A connected Cluster that answers every ask with `TAIL`, recording what Cloud asked and the scope it asked under. */
const connected = (
  asked: Array<CloudQuery>, readables: Array<ReadonlyArray<string> | null> = [], sealeds: Array<ReadonlyArray<string> | null> = [],
): ScopedRuntimeClientSession => ({
  status: "connected",
  connected: asTestDouble<PloyzSession>()({
    agentAsk: (query: CloudQuery, readable: ReadonlyArray<string> | null, sealed: ReadonlyArray<string> | null) => Effect.sync(() => {
      asked.push(query);
      readables.push(readable);
      sealeds.push(sealed);
      return TAIL;
    }),
  }),
});

describe("callCloud", () => {
  it.live("answers a logs ask with the tail the Organization runtime reads", () =>
    Effect.gen(function* () {
      const asked: Array<CloudQuery> = [];
      const opens: Array<string> = [];
      const services = yield* storeTestCloud();
      const heard = yield* callCloud(member, { ask: LOGS }).pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(heard).toEqual({ ok: true, value: TAIL });
      expect(asked).toEqual([LOGS]);
      expect(opens).toEqual([ORGANIZATION]);
    }));

  // Catches a logs ask that names which values are Sealed, so the Servers would print the rest: Cloud knows no Sealed
  // names, so every ask goes with none named, which scrubs every env value, whatever the ask carries.
  it.live("asks for logs with every env value scrubbed, whatever the ask carries", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      const asked: Array<CloudQuery> = [];
      const sealeds: Array<ReadonlyArray<string> | null> = [];
      const heard = (query: CloudQuery) => callCloud(member, { ask: query }).pipe(runtime(connected(asked, [], sealeds), []), Effect.provide(services));

      expect(yield* heard(LOGS)).toEqual({ ok: true, value: TAIL });
      expect(yield* heard({ ...LOGS, sealed: ["PLAIN"] } as CloudQuery)).toEqual({ ok: true, value: TAIL });
      expect(yield* heard({ ...LOGS, namespace: "someone-elses" })).toEqual({ ok: true, value: TAIL });
      expect(sealeds).toEqual([null, null, null]);
    }));

  // Catches support reading logs the Organization keeps from it, which the Logs tab refuses.
  it.live("refuses support the Organization doesn't show its logs to, before opening the runtime", () =>
    Effect.gen(function* () {
      const asked: Array<CloudQuery> = [];
      const opens: Array<string> = [];
      const support: Caller = { ...member, role: null, support: { variables: true, configs: true, logs: false } };
      const services = yield* storeTestCloud();
      const heard = yield* callCloud(support, { ask: LOGS }).pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(heard).toEqual({
        ok: false,
        refusal: { code: "forbidden", message: "This Organization doesn't show its container logs to Ployz support.", details: null },
      });
      const showsLogs = { ...member, support: { variables: false, configs: false, logs: true } };
      const serverLogs = yield* callCloud(showsLogs, { ask: { query: "server_logs", process: "ployz", server: null, lines: 100, since: null } })
        .pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(serverLogs).toEqual({
        ok: false,
        refusal: { code: "forbidden", message: "Ployz support can't read an Organization's Server logs.", details: null },
      });
      expect(opens).toEqual([]);
      expect(asked).toEqual([]);

      const allowed = yield* callCloud(showsLogs, { ask: LOGS }).pipe(runtime(connected(asked), opens), Effect.provide(services));
      expect(allowed).toEqual({ ok: true, value: TAIL });
    }));

  // Catches a token held to one Environment reading another's logs, metrics or containers, now that Cloud can't tell
  // which Namespace an Environment runs in from the token.
  it.live("lets a Read only token read logs, and holds a token held to an Environment to no Namespace at all", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE })])
        .pipe(Effect.provide(services));
      const token = (grant: TokenGrant): Caller => ({ ...member, credential: { kind: "token", id: "t", grant, made: "cli" } });
      const reader = token(READ_GRANT);
      const held = token(ciGrant(STAGING));
      const logs = (namespace: string): CloudQuery => ({ ...LOGS, namespace });
      const metrics = (namespace: string): CloudQuery => ({ query: "metrics", subject: { kind: "service", namespace, service: "web" }, since: { kind: "minutes_ago", minutes: 10 }, deployment: null });
      const containers = (namespace: string): CloudQuery => ({ query: "containers", namespace, service: null });
      const refused = { ok: false, refusal: { code: "forbidden", message: "This token can deploy only to the Environment it was made for.", details: { environment: STAGING } } };
      const asked: Array<CloudQuery> = [];
      const readables: Array<ReadonlyArray<string> | null> = [];
      const heard = (caller: Caller, query: CloudQuery) => callCloud(caller, { ask: query }).pipe(runtime(connected(asked, readables), []), Effect.provide(services));

      expect(yield* heard(reader, logs("shop-production"))).toEqual({ ok: true, value: TAIL });
      for (const namespace of ["shop-production", "shop-staging"]) {
        for (const query of [logs(namespace), metrics(namespace), containers(namespace)]) {
          expect(yield* heard(held, query)).toEqual(refused);
        }
      }
      expect(yield* heard(held, { query: "server_logs", process: "ployz", server: null, lines: 100, since: null })).toEqual(refused);
      expect(asked).toEqual([logs("shop-production")]);

      expect(yield* heard(held, { query: "servers", only: null })).toMatchObject({ ok: true });
      expect(readables).toEqual([null, []]);
    }));

  // Catches an Organization that never added a Server told its Servers aren't answering, or its Server list refused.
  it.live("lists no Servers for an Organization with none, and tells it to add one for a logs ask", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* seedStoreOrganization(ORGANIZATION).pipe(Effect.provide(services));
      for (const opened of [{ status: "unreachable", error: null }, { status: "no_connection" }] as const) {
        expect(yield* callCloud(member, { ask: { query: "servers", only: null } }).pipe(runtime(opened, []), Effect.provide(services))).toEqual({
          ok: true,
          value: { servers: [], seen: expect.objectContaining({ from: "cloud_cache", unanswered: [] }), adding: [] },
        });
        expect(yield* callCloud(member, { ask: LOGS }).pipe(runtime(opened, []), Effect.provide(services))).toEqual({
          ok: false,
          refusal: { code: "conflict", message: NO_SERVERS_MESSAGE, details: { fix: { fix: "connect_servers" } } },
        });
      }
    }));

  // Catches an unreachable Cluster surfacing as a crash, an empty tail, or the no-Servers refusal.
  it.live("refuses a logs ask clearly when the Organization's Servers aren't connected", () =>
    Effect.gen(function* () {
      const services = yield* storeTestCloud();
      yield* Effect.all([seedStoreOrganization(ORGANIZATION), enrollStoreServer(ORGANIZATION, { secret: "ppair_fixture_store", server: MACHINE })])
        .pipe(Effect.provide(services));
      for (const opened of [{ status: "unreachable", error: null }, { status: "no_connection" }] as const) {
        const heard = yield* callCloud(member, { ask: LOGS }).pipe(runtime(opened, []), Effect.provide(services));
        expect(heard).toEqual({
          ok: false,
          refusal: { code: "unavailable", message: SERVERS_UNANSWERED_MESSAGE, details: { fix: { fix: "connect_servers" } } },
        });
      }
    }));
});
