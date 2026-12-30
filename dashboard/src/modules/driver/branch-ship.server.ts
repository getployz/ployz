import "@tanstack/react-start/server-only";
import { randomUUID } from "node:crypto";
import type { DriveReport, LeftOut, PushRule } from "@ployz/sdk";
import { and, desc, eq, gte, isNull, lt, or, sql } from "drizzle-orm";
import { Effect } from "effect";
import { checkedNow } from "#/db/tables";
import { within } from "#/modules/inngest/attempt-row.server";
import type { RunEnd } from "#/modules/inngest/attempt-lifecycle";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import { Database } from "#/server/database.server";
import { type BranchToShip, branchLane, type DriveAsk, driveRequested, DRIVE_LIMIT_HOURS } from "./driver.events";
import { branchShip, type ServiceEnd, servicePick, type ServiceRef } from "./tables";

/** A drive of one branch: whose, which, and the key of the event that asked for it. */
export type BranchDrive = BranchToShip & { readonly organizationId: string; readonly key: string };

/** How long an ask waits, with nothing else built on its branch, before its run counts as lost. */
const ASK_LOST_HOURS = 4;

const hoursAgo = (hours: number) => sql`${checkedNow()} - make_interval(hours => ${hours})`;
const isWaiting = sql<boolean>`(${branchShip.askedKey} is not null
  and greatest(${branchShip.askedAt}, ${branchShip.startedAt}, ${branchShip.endedAt}) > ${hoursAgo(ASK_LOST_HOURS)})`;
const isBuilding = sql<boolean>`(${branchShip.endedAt} is null and ${branchShip.startedAt} is not null
  and ${branchShip.startedAt} > ${hoursAgo(DRIVE_LIMIT_HOURS)})`;

const branchOf = (drive: Pick<BranchDrive, "organizationId" | "repositoryId" | "branch">) => and(
  eq(branchShip.organizationId, drive.organizationId), eq(branchShip.repositoryId, drive.repositoryId), eq(branchShip.branch, drive.branch),
);

export const servicesOf = (rules: readonly PushRule[]): ServiceRef[] =>
  rules.flatMap(({ namespace, services }) => services.map((service) => ({ namespace, service })));

const sameService = (left: ServiceRef, right: ServiceRef) => left.namespace === right.namespace && left.service === right.service;
export const among = (services: readonly ServiceRef[]) => (one: ServiceRef) => services.some((service) => sameService(service, one));

const holds = (column: typeof branchShip.services | typeof branchShip.askedServices, service: ServiceRef) =>
  sql<boolean>`${column} @> ${JSON.stringify([{ namespace: service.namespace, service: service.service }])}::jsonb`;
/** The Services of the ask that waits, if one does, with those `excluded` asks for. */
const askedTogether = sql`case when ${isWaiting} then (
  select jsonb_agg(distinct service) from jsonb_array_elements(${branchShip.askedServices} || excluded.asked_services) service
) else excluded.asked_services end`;

/** Ask for a branch's newest commit for `services` in the branch's own lane, or join the ask that already waits for its turn there. */
export const askForHead = Effect.fn("BranchShip.ask")(function* (organizationId: string, source: BranchToShip, services: readonly ServiceRef[]) {
  const key = `ask:${randomUUID()}`;
  yield* (yield* Database).transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [row] = yield* drizzle.insert(branchShip)
      .values({ organizationId, repositoryId: source.repositoryId, branch: source.branch, services: [], askedServices: services, askedKey: key, askedAt: sql`now()` })
      .onConflictDoUpdate({
        target: [branchShip.organizationId, branchShip.repositoryId, branchShip.branch],
        set: {
          askedServices: askedTogether,
          askedKey: sql`case when ${isWaiting} then ${branchShip.askedKey} else ${key} end`,
          askedAt: sql`case when ${isWaiting} then ${branchShip.askedAt} else now() end`,
        },
      })
      .returning({ askedKey: branchShip.askedKey });
    if (row?.askedKey !== key) return;
    yield* enqueueEvent(driveRequested.create({
      organizationId, key, lane: branchLane(organizationId, source.repositoryId, source.branch), ask: { kind: "head", ...source, services },
    }));
  }));
});

/** The time by the clock that every drive's start and end is kept in. */
export const shipClock = Effect.fn("BranchShip.clock")(function* () {
  const { drizzle } = yield* Database;
  const [read] = yield* drizzle.execute<{ ms: number }>(sql`select (extract(epoch from ${checkedNow()}) * 1000)::float8 as ms`, "objects");
  return yield* Effect.fromNullishOr(read?.ms);
});

/**
 * The Services `drive` was asked for: its own, with those that joined it while it waited. A retry of a drive that started
 * ships what it started with. A row asked for before Cloud kept `askedServices` names none.
 */
export const askedOf = Effect.fn("BranchShip.asked")(function* (drive: BranchDrive, own: readonly ServiceRef[] | undefined) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(branchShip).where(branchOf(drive));
  if (row?.askedKey === drive.key) return row.askedServices.length > 0 ? row.askedServices : own;
  return row?.driveKey === drive.key ? row.services : own;
});

/** Keep each of `services` on the image a person picked for it in a Deploy handed over at `at`. */
export const keepPicks = Effect.fn("BranchShip.pick")(function* (organizationId: string, services: readonly ServiceRef[], at: number) {
  if (services.length === 0) return;
  const { drizzle } = yield* Database;
  yield* drizzle.insert(servicePick).values(services.map((service) => ({ organizationId, ...service, pickedAt: new Date(at) }))).onConflictDoUpdate({
    target: [servicePick.organizationId, servicePick.namespace, servicePick.service],
    set: { pickedAt: sql`greatest(${servicePick.pickedAt}, excluded.picked_at)` },
  });
});

/** Let `services` ship again, for a push sent at `sentAt`, or because a person asked for their newest code. */
export const dropPicks = Effect.fn("BranchShip.unpick")(function* (organizationId: string, services: readonly ServiceRef[], sentAt?: number) {
  if (services.length === 0) return;
  const { drizzle } = yield* Database;
  yield* drizzle.delete(servicePick).where(and(
    eq(servicePick.organizationId, organizationId),
    or(...services.map(({ namespace, service }) => and(eq(servicePick.namespace, namespace), eq(servicePick.service, service)))),
    sentAt === undefined ? undefined : lt(servicePick.pickedAt, new Date(sentAt)),
  ));
});

/** The Services that stay on the image a person picked for them. */
export const readPicks = Effect.fn("BranchShip.picks")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  return yield* drizzle.select({ namespace: servicePick.namespace, service: servicePick.service }).from(servicePick)
    .where(eq(servicePick.organizationId, organizationId));
});

/** The Services a plan for `namespace` names, and those whose image it `replaced`, as the Servers ran them at `at`. */
export type Replaced = { readonly at: number; readonly namespace: string; readonly planned: readonly string[]; readonly replaced: readonly string[] };

/**
 * What the last drive of each of `branches` shipped and a plan took the place of: a Service whose image the plan
 * replaced, or any the plan names when that drive landed it while the plan ran.
 */
export const shipsReplaced = Effect.fn("BranchShip.replaced")(function* (
  organizationId: string, branches: readonly BranchToShip[], { at, namespace, planned, replaced }: Replaced,
) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ row: branchShip, building: isBuilding, ended: sql<boolean>`coalesce(${gte(branchShip.endedAt, new Date(at))}, false)` })
    .from(branchShip).where(eq(branchShip.organizationId, organizationId));
  return rows.flatMap(({ row: { repositoryId, branch, services }, building, ended }) => {
    if (!branches.some((one) => one.repositoryId === repositoryId && one.branch === branch)) return [];
    const landedMeanwhile = building ? services.some((ship) => ship.namespace !== namespace) : ended;
    const names = landedMeanwhile ? planned : replaced;
    const overtaken = services.filter((ship) => ship.namespace === namespace && names.includes(ship.service));
    return overtaken.length > 0 ? [{ repositoryId, branch, services: overtaken }] : [];
  });
});

/**
 * Record that `drive` ships its branch's newest commit once the rule that covers `services` is held. A Service's first
 * build waits from the moment a person signs, whatever has to land before it starts.
 */
export const expectHead = Effect.fn("BranchShip.expect")(function* (drive: BranchDrive, services: readonly ServiceRef[]) {
  const { organizationId, repositoryId, branch, key } = drive;
  const { drizzle } = yield* Database;
  yield* drizzle.insert(branchShip).values({ organizationId, repositoryId, branch, services: [], askedServices: services, askedKey: key, askedAt: sql`now()` }).onConflictDoUpdate({
    target: [branchShip.organizationId, branchShip.repositoryId, branchShip.branch],
    set: { askedServices: askedTogether, askedKey: key, askedAt: sql`now()` },
  });
});

/** End the ask `drive` recorded, for a drive that will never start. One that started, or was asked for since, stays. */
export const dropAsk = Effect.fn("BranchShip.drop")(function* (drive: BranchDrive, reason: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ services: branchShip.askedServices }).from(branchShip).where(and(branchOf(drive), eq(branchShip.askedKey, drive.key)));
  if (row === undefined) return 0;
  yield* driveSkipped(drive, null, row.services, { state: "failed", reason: within(reason) });
  return 1;
});

/** Record that `drive` builds `commit`. Its own ask waits no longer; one made since still does. */
export const driveStarted = Effect.fn("BranchShip.started")(function* (drive: BranchDrive, commit: string, services: readonly ServiceRef[]) {
  const { organizationId, repositoryId, branch, key } = drive;
  const started = { services, driveKey: key, commit, startedAt: sql`now()`, endedAt: null, ends: null };
  const { drizzle } = yield* Database;
  yield* drizzle.insert(branchShip).values({ organizationId, repositoryId, branch, ...started }).onConflictDoUpdate({
    target: [branchShip.organizationId, branchShip.repositoryId, branchShip.branch],
    set: { ...started, askedKey: sql`nullif(${branchShip.askedKey}, ${key})` },
  });
});

export const driveEnded = Effect.fn("BranchShip.ended")(function* (drive: BranchDrive, ends: readonly ServiceEnd[]) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(branchShip).set({ ends, endedAt: sql`now()` }).where(and(branchOf(drive), eq(branchShip.driveKey, drive.key)));
});

/** End `drive` before it built anything, the same way for every Service it was to ship. */
export const driveSkipped = Effect.fn("BranchShip.skipped")(function* (
  drive: BranchDrive, commit: string | null, listed: readonly ServiceRef[], end: Pick<ServiceEnd, "state" | "reason">,
) {
  const { organizationId, repositoryId, branch, key } = drive;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ askedKey: branchShip.askedKey, askedServices: branchShip.askedServices }).from(branchShip).where(branchOf(drive));
  const servicesAskedFor = row?.askedKey === key ? row.askedServices : [];
  const services = listed.length > 0 ? listed : servicesAskedFor;
  if (services.length === 0) return;
  const ended = {
    services, driveKey: key, commit, startedAt: sql`now()`, endedAt: sql`now()`, ends: services.map((service) => ({ ...service, ...end })),
  };
  yield* drizzle.insert(branchShip).values({ organizationId, repositoryId, branch, ...ended }).onConflictDoUpdate({
    target: [branchShip.organizationId, branchShip.repositoryId, branchShip.branch],
    set: { ...ended, askedKey: sql`nullif(${branchShip.askedKey}, ${key})` },
  });
});

export const NEVER_STARTED = "Nothing shipped: Ployz Cloud couldn't reach your servers or read the branch. Once a server is online, try again.";
const LOST = "Ployz Cloud lost this deploy before it ended, so the commit may or may not be live. Try again to ship the newest one.";

/**
 * Close what a run that failed for good or was cancelled leaves behind, so nothing keeps waiting or building. A drive
 * that had started may have changed the Servers before its worker was lost, so its end is unknown.
 */
export const closeLostDrive = Effect.fn("BranchShip.close")(function* (organizationId: string, key: string, ask: DriveAsk, end: RunEnd) {
  if (ask.kind !== "head" && ask.kind !== "push") return 0;
  const drive = { organizationId, key, repositoryId: ask.repositoryId, branch: ask.branch };
  const { drizzle } = yield* Database;
  const [started] = yield* drizzle.select({ services: branchShip.services }).from(branchShip)
    .where(and(branchOf(drive), eq(branchShip.driveKey, key), isNull(branchShip.endedAt)));
  yield* Effect.logWarning("A branch's drive was lost.", { organizationId, repositoryId: ask.repositoryId, end, started: started !== undefined });
  if (started === undefined) return yield* dropAsk(drive, NEVER_STARTED);
  yield* driveEnded(drive, started.services.map((service) => ({ ...service, state: "unknown", reason: LOST })));
  return 1;
});

type Deploy = DriveReport["deploys"][number];

const LEFT_OUT = {
  stopped: { state: "unknown", reason: "It's stopped, and a push doesn't start it. Start it, then push again." },
  discarded: { state: "failed", reason: "It was discarded before it ever ran." },
  rolled_back: { state: "unchanged", reason: "It was rolled back before this push went live. The next push ships." },
} as const satisfies Record<LeftOut, Pick<ServiceEnd, "state" | "reason">>;

const endOf = (deploy: Deploy | undefined, service: string): Pick<ServiceEnd, "state" | "reason"> => {
  if (deploy === undefined) return { state: "unknown", reason: "The servers didn't say how this deploy ended." };
  const left = deploy.left_out?.[service];
  if (left !== undefined) return LEFT_OUT[left];
  const { ended } = deploy;
  if (ended.status === "unchanged") return { state: "unchanged", reason: null };
  if (ended.status === "refused") return { state: "failed", reason: within(ended.message) };
  const { outcome, partial, unreached, stopped_by } = ended;
  if (partial.length > 0) return { state: "unknown", reason: "Another deploy ran at the same time, so this commit may not be the one that's live." };
  const result = outcome.services.find((ran) => ran.service === service)?.result ?? (outcome.type === "success" ? "new" : "not_started");
  switch (result) {
    case "new":
    case "updated":
      return { state: "live", reason: unreached.length === 0 ? null : `${unreached.length === 1 ? "One server" : `${unreached.length} servers`} didn't answer and may still run the version before.` };
    case "unconfirmed":
      return { state: "unknown", reason: "The new version started, but not every server confirmed sending it requests." };
    case "newer":
      return { state: "unknown", reason: "A newer deploy took over, and its version is the one that's live." };
    case "old":
    case "not_started":
    case "unrecognized":
      return { state: "failed", reason: within(stopped_by ?? "The deploy stopped before it finished.") };
  }
};

/** How a drive left each Service of `rules`, from the Deploy it ran under that Service's own rule. It never named those `kept` on a person's pick. */
export const endsOf = (rules: readonly PushRule[], report: DriveReport, kept: readonly ServiceRef[] = []): ServiceEnd[] => rules.flatMap(({ rule, namespace, services }) => {
  const deploy = report.deploys.find((ran) => ran.rule === rule);
  return services.map((service) => ({
    namespace, service,
    ...(among(kept)({ namespace, service }) ? LEFT_OUT.rolled_back : endOf(deploy, service)),
  }));
});

type Shipped = { readonly state: "building" | ServiceEnd["state"]; readonly commit: string | null; readonly reason: string | null; readonly at: Date | null };

/** How shipping a Service's newest code goes. `last` is the drive before the ask that waits. */
export type ServiceShip = BranchToShip & (Shipped | {
  readonly state: "waiting"; readonly commit: null; readonly reason: null; readonly at: Date | null; readonly last: Shipped | null;
});

/** What Cloud knows of a Service's newest code, or null when no drive of a branch that ships it was recorded. */
export const readServiceShip = Effect.fn("BranchShip.read")(function* (organizationId: string, { namespace, service }: ServiceRef) {
  const { drizzle } = yield* Database;
  const [driven, asked] = [holds(branchShip.services, { namespace, service }), holds(branchShip.askedServices, { namespace, service })];
  const isAsked = sql<boolean>`(${branchShip.askedKey} is not null and ${asked})`;
  const [found] = yield* drizzle.select({ row: branchShip, waiting: isWaiting, building: isBuilding, driven, asked: isAsked }).from(branchShip)
    .where(and(eq(branchShip.organizationId, organizationId), or(driven, isAsked)))
    .orderBy(desc(sql`greatest(${branchShip.askedAt}, ${branchShip.startedAt}, ${branchShip.endedAt})`)).limit(1);
  if (found === undefined) return null;
  const { row, waiting, building } = found;
  const last = ((): Shipped | null => {
    if (!found.driven) return null;
    if (building) return { state: "building", commit: row.commit, reason: null, at: row.startedAt };
    if (row.startedAt === null) return null;
    if (row.endedAt === null) return { state: "unknown", commit: row.commit, reason: LOST, at: row.startedAt };
    const end = row.ends?.find((ended) => ended.namespace === namespace && ended.service === service);
    return end === undefined ? null : { state: end.state, commit: row.commit, reason: end.reason, at: row.endedAt };
  })();
  const source = { repositoryId: row.repositoryId, branch: row.branch };
  if (found.asked && waiting) return { ...source, state: "waiting", commit: null, reason: null, at: row.askedAt, last } satisfies ServiceShip;
  if (found.asked) return { ...source, state: "unknown", commit: null, reason: LOST, at: row.askedAt } satisfies ServiceShip;
  return last === null ? null : { ...source, ...last } satisfies ServiceShip;
});
