import { it } from "@effect/vitest";
import type { MachineId } from "@ployz/sdk";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { describe, expect } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { CONTROL_TOOLS } from "#/modules/agent/control-tools.server";
import type { AgentCaller } from "#/modules/identity/actor";
import { controlCopies, controlService, type ServiceAction } from "#/modules/live-cluster/service-control.server";
import { member } from "#/modules/organization/tables";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { PloyzProviderError, type PloyzSession, RpcError } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { withRows } from "#/test/organization-runtime";
import { seedStoreOrganization, storeTestCloud } from "#/test/store-cloud";

const ORGANIZATION = "00000000-0000-4000-8000-00000000d401";

const OUTSIDER = "00000000-0000-4000-8000-00000000d4ff";

const refused = (message: string) => new PloyzProviderError({ operation: "start container", cause: new RpcError({ code: "conflict", message, details: null }) });

/** web on three Servers, with a pre-deploy hook beside it and web-4 off. `stops` and `restarts` name the Servers that fail, `unrouted` those whose copy ends up without requests. */
const servers = ({ stops = [], restarts = [], unrouted = [] }: { stops?: string[]; restarts?: string[]; unrouted?: string[] } = {}) => {
  const asked: string[] = [];
  const act = (verb: string, failing: string[]) => (machine: string) => Effect.suspend(() => {
    asked.push(`${verb} ${machine}`);
    return failing.includes(machine) ? Effect.fail(refused(`${machine} won't ${verb} it.`)) : Effect.void;
  });
  const copy = (server: string, hook = false) => ({ server, machine: server, container: `${server}-web`, state: "running" as const, routed: !hook && !unrouted.includes(server), hook });
  const session = asTestDouble<PloyzSession>()({
    observeService: () => Effect.succeed({
      copies: [copy("web-1"), copy("web-1", true), copy("web-2"), copy("web-3")],
      unanswered: [{ machine: "4".repeat(32) as MachineId, name: "web-4" }],
    }),
    stopContainer: act("stop", stops),
    startContainer: (machine: string) => Effect.as(act("start", [])(machine), "serving" as const),
    restartContainer: (machine: string) => Effect.as(act("restart", restarts)(machine), "serving" as const),
  });
  return { asked, session };
};

const control = (action: ServiceAction, failing?: Parameters<typeof servers>[0]) => {
  const { asked, session } = servers(failing);
  return Effect.map(controlCopies(session, { namespace: "shop--production", service: "web", action }), (result) => ({ asked, result }));
};

describe("controlCopies", () => {
  it.effect("restarts one copy at a time, and ends at the first that doesn't come back", () => Effect.gen(function* () {
    const all = yield* control("restart");
    expect(all.asked).toEqual(["restart web-1", "restart web-2", "restart web-3"]);
    expect(all.result).toEqual({ done: ["web-1", "web-2", "web-3"], failed: [], untouched: [], unanswered: ["web-4"] });

    const cut = yield* control("restart", { restarts: ["web-2"] });
    expect(cut.asked).toEqual(["restart web-1", "restart web-2"]);
    expect(cut.result).toMatchObject({ done: ["web-1"], failed: [{ server: "web-2", reason: "didn't restart: web-2 won't restart it." }], untouched: ["web-3"] });
  }));

  it.effect("says a copy is down, and what brings it back, when a restart left it without requests", () => Effect.gen(function* () {
    const { result } = yield* control("restart", { restarts: ["web-1"], unrouted: ["web-1"] });
    expect(result).toMatchObject({ done: [], failed: [{ server: "web-1", reason: "didn't restart: web-1 won't restart it. It's down there until you start or deploy web." }], untouched: ["web-2", "web-3"] });
  }));

  it.effect("stops every copy it can when one refuses", () => Effect.gen(function* () {
    const { result } = yield* control("stop", { stops: ["web-1"] });
    expect(result).toEqual({ done: ["web-2", "web-3"], failed: [{ server: "web-1", reason: "didn't stop: web-1 won't stop it." }], untouched: [], unanswered: ["web-4"] });
  }));
});

it.live("only a member, or an agent of theirs, reaches the Servers, and never Ployz's own Services", () => Effect.gen(function* () {
  const services = yield* storeTestCloud();
  const { asked, session } = servers();
  const opened: string[] = [];
  const runtime = withRows({
    cancel: () => Effect.void, attach: () => Effect.void,
    open: (organizationId: string) => Effect.sync(() => {
      opened.push(organizationId);
      return { status: "connected" as const, connected: session };
    }),
  });
  yield* Effect.gen(function* () {
    const ada = yield* seedStoreOrganization(ORGANIZATION);
    const { drizzle } = yield* Database;
    const person = (userId: string, namespace = "shop--production") =>
      Effect.result(controlService({ userId }, { organizationSlug: "shop", namespace, service: "web", action: "stop" }));
    const agent = (userId: string, namespace = "shop--production") => Effect.forEach(CONTROL_TOOLS, (tool) => tool.run(
      { userId, organization: { id: ORGANIZATION, slug: "shop" }, credential: { kind: "session", id: "s" }, role: "owner", support: null, via: "agent" } satisfies AgentCaller,
      { namespace, service: "web" }, new URL("http://localhost"),
    ));
    const refusedAs = (tag: string) => ({ _tag: "Failure", failure: { _tag: tag } });

    expect(yield* person(OUTSIDER)).toMatchObject(refusedAs("NotFound"));
    expect((yield* agent(OUTSIDER)).map((outcome) => outcome.ok)).toEqual([false, false, false]);
    expect(yield* person(ada, "ployz-system")).toMatchObject(refusedAs("Validation"));
    expect((yield* agent(ada, "ployz-system")).map((outcome) => outcome.ok)).toEqual([false, false, false]);
    expect(opened).toEqual([]);

    yield* drizzle.update(member).set({ role: "member" }).where(eq(member.userId, ada));
    expect(yield* person(ada)).toMatchObject({ _tag: "Success", success: { finished: true, done: ["web-1", "web-2", "web-3"] } });
    expect(yield* agent(ada)).toMatchObject(CONTROL_TOOLS.map(() => ({ ok: true, value: { finished: true } })));
    expect(asked.length).toBeGreaterThan(0);
  }).pipe(Effect.provideService(OrganizationRuntime, runtime), Effect.provide(services));
}), 30_000);
