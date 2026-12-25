import { it } from "@effect/vitest";
import type { LogEvent, LogOptions } from "@ployz/sdk";
import { Effect } from "effect";
import { expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { Auth, type AuthService, type AuthSession } from "#/modules/identity/auth.server";
import { user } from "#/modules/identity/tables";
import { SupportStaff, supportStaffOf } from "#/modules/organization/access.server";
import { member, organization } from "#/modules/organization/tables";
import { type ConnectedRuntimeClient, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { organizationSupportAccess } from "#/modules/support-access/tables";
import { Database } from "#/server/database.server";
import { publicErrorResponse } from "#/server/public-error";
import { containerLogs, historyPage, historyServices, historyStatus } from "#/routes/api/runtime/-logs.handler";
import { withRows } from "#/test/organization-runtime";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ACME = "00000000-0000-4000-8000-0000000000c1";
const OTHER = "00000000-0000-4000-8000-0000000000d2";
const PLACE = { organizationSlug: "acme", projectSlug: "shop", environmentSlug: "production" };

const get = (path: string, search: Record<string, string>) => new Request(`http://localhost/api/runtime/${path}?${new URLSearchParams(search)}`);
const post = (body: Record<string, string>) => new Request("http://localhost/api/runtime/logs", { method: "POST", body: JSON.stringify(body) });

const answered = <E, R>(handler: Effect.Effect<Response, E, R>) => Effect.catch(handler, (error) => Effect.succeed(publicErrorResponse(error)));

it.live("shows an Environment's logs only to who may read them, and never more than its containers'", () => Effect.gen(function* () {
  const services = yield* storeTestCloud();
  yield* Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const owner = yield* seedStoreOrganization(ACME, { name: "Acme", slug: "acme" });
    const people = yield* drizzle.insert(user).values([
      { email: "bo@example.test", name: "Bo" }, { email: "staff@example.test", name: "Staff" },
    ]).returning({ id: user.id });
    const [outsider = "", staff = ""] = people.map(({ id }) => id);
    yield* drizzle.insert(organization).values({ id: OTHER, name: "Other", slug: "other" });
    yield* drizzle.insert(member).values({ userId: outsider, organizationId: OTHER, role: "owner" });

    const read: LogOptions[] = [];
    const opened: string[] = [];
    async function* lines(options: LogOptions): AsyncIterable<LogEvent> {
      read.push(options);
      yield { type: "source_gone", machineId: "m", containerId: "c" };
    }
    const runtime = withRows({
      cancel: () => Effect.void, attach: () => Effect.void,
      open: (organizationId: string) => Effect.sync(() => {
        opened.push(organizationId);
        return { status: "connected" as const, connected: asTestDouble<ConnectedRuntimeClient>()({ logs: (options: LogOptions) => Effect.succeed(lines(options)) }) };
      }),
    });
    const as = (userId: string | null) => <E, R>(handler: Effect.Effect<Response, E, R>) => answered(handler).pipe(
      Effect.provideService(Auth, asTestDouble<AuthService>()({
        getSession: () => Effect.succeed(userId === null ? null : asTestDouble<AuthSession>()({ user: { id: userId } })),
      })),
      Effect.provideService(SupportStaff, supportStaffOf([staff])),
      Effect.provideService(OrganizationRuntime, runtime),
    );
    const everyRoute = (userId: string | null, place = PLACE) => Effect.all([
      containerLogs(get("logs", place)).pipe(as(userId)),
      historyPage(post(place)).pipe(as(userId)),
      historyServices(get("log-history-services", place)).pipe(as(userId)),
      historyStatus(get("log-history-status", { organizationSlug: place.organizationSlug })).pipe(as(userId)),
    ]).pipe(Effect.map((responses) => responses.map(({ status }) => status)));

    expect(yield* everyRoute(null)).toEqual([401, 401, 401, 401]);
    expect(yield* everyRoute(outsider)).toEqual([404, 404, 404, 404]);
    expect(yield* everyRoute(staff)).toEqual([404, 404, 404, 404]);
    expect(yield* everyRoute(owner, { ...PLACE, projectSlug: "my--shop" })).toEqual([422, 422, 422, 200]);

    // Support let in, but not shown logs: told so on the stream, refused everywhere else.
    yield* drizzle.insert(organizationSupportAccess).values({ organizationId: ACME, allowed: true, variables: true, configs: true, logs: false });
    expect((yield* everyRoute(staff)).slice(1)).toEqual([403, 403, 403]);
    const hidden = yield* containerLogs(get("logs", PLACE)).pipe(as(staff));
    expect(yield* Effect.promise(() => hidden.text())).toContain("event: hidden");

    for (const [key, value] of [["machineId", "m"], ["containerId", "c"], ["namespace", "ployz-system"], ["target", "machine"]] as const) {
      const wider = { ...PLACE, [key]: value };
      expect((yield* containerLogs(get("logs", wider)).pipe(as(owner))).status).toBe(422);
      expect((yield* historyPage(post(wider)).pipe(as(owner))).status).toBe(422);
    }
    expect(opened).toEqual([]);

    const shown = yield* containerLogs(get("logs", PLACE)).pipe(as(owner));
    expect(yield* Effect.promise(() => shown.text())).toContain("event: live");
    expect(opened).toEqual([ACME]);
    expect(read.map(({ filter }) => filter)).toEqual([{ namespace: "shop--production" }, { namespace: "shop--production" }]);
  }).pipe(Effect.provide(services));
}));
