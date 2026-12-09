import "@tanstack/react-start/server-only";
import { hasFirstServer } from "#/modules/organization-setup/organization-setup.server";
import { randomUUID } from "node:crypto";
import { and, desc, eq, exists, inArray, isNull, lt, or, sql } from "drizzle-orm";
import type { ConfigTrusted, PlanView, PublishedHostname, RuntimeView } from "@ployz/sdk";
import { Effect, Schedule } from "effect";
import type { OperationAsked } from "#/modules/operations/asked";
import { loadClusterDomain } from "#/modules/cluster-domain/cluster-domain.server";
import { doorsOpenOn, publicSpecifiedAnywhere } from "#/modules/ingress/door-frames";
import { loadCloudflareSetup } from "#/modules/ingress/cloudflare.source.server";
import { type PlannedRedeploy, planSwitch } from "#/modules/ingress/addresses";
import { listPublicAddresses } from "#/modules/ingress/addresses.server";
import { machineEnrollmentToken } from "#/modules/machines/tables";
import { organizationPairing } from "#/modules/runtime/tables";
import { callStore, readStore } from "#/modules/config-store/config-store.server";
import { switchedDomainEvidence } from "#/modules/config-store/domain-evidence.server";
import { blocked, versionService } from "#/modules/deploy-approval/deploy-tap";
import { type DeployTap, gate, SIGNS } from "#/modules/deploy-approval/deploy-tap.server";
import type { Actor } from "#/modules/identity/actor";
import { requireOperator } from "#/modules/ingress/doors.access.server";
import { publishedOf } from "#/modules/runtime/published-hostnames";
import { owners } from "#/modules/config-store/store-lookup.server";
import { SERVERS_UNANSWERED_MESSAGE, StoreRefused } from "#/lib/refusal";
import {
  type CloudflareSetup,
  type ClusterIngressObservation,
  type ClusterIngressView,
  DOORS_PENDING_LIMIT_MS,
  DOORS_RUNNING_LIMIT_MS,
  type KnownRoutes,
  type LatestDoorsChange,
  type MovedHostname,
  collidingMoves,
  collisionGap,
  keptHostnames,
  movedHostnames,
  observationGap,
  redeployScope,
  routeKey,
  switchProblem,
  unknownGap,
  unknownHostnames,
  wantWords,
} from "#/modules/ingress/doors";
import type { DoorsState, DoorsWant } from "#/modules/ingress/doors.states";
import { activeDoorsAttempt, lockIngressRows } from "#/modules/ingress/doors.lock.server";
import { type RedeployPorts, redeployMoved, runSwitch } from "#/modules/ingress/doors.run";
import { ingressDoorsAttempt, organizationCloudflareIngress, type SwitchSigned } from "#/modules/ingress/tables";
import { type IngressDoorsRequestedEventData, ingressDoorsRequested } from "#/modules/ingress/ingress.events";
import { observeClusterEnrollment } from "#/modules/machines/enrollment.server";
import { isBuilding, unconfirmedServers } from "#/modules/machines/server-status";
import { refusalWords } from "#/modules/machines/server-web-traffic.server";
import { enqueueEvent } from "#/modules/inngest/outbox.server";
import { firstRuntimeRows, OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { ServerLacks } from "#/modules/runtime/daemon-compat";
import { PloyzProviderError, type PloyzSession } from "#/modules/runtime/ployz.server";
import { Database } from "#/server/database.server";
import { Conflict, NotFound } from "#/server/public-error";
import { checkedNow } from "#/db/tables";
import { incompleteKeys } from "#/modules/runtime/runtime-view";

type AttemptRow = typeof ingressDoorsAttempt.$inferSelect;
type DoorsRequest = IngressDoorsRequestedEventData;
export type DoorsRunReply = { readonly attemptId: string; readonly state: DoorsState };

const ACTIVE_STATES: readonly DoorsState[] = ["pending", "running"];
const MESSAGE_LIMIT = 1024;

const within = (text: string) => (text.length > MESSAGE_LIMIT ? `${text.slice(0, MESSAGE_LIMIT - 1)}…` : text);
const failed = (failure: string) => ({ state: "failed", failure: within(failure), endedAt: sql`now()` }) as const;
const finished = () => ({ state: "finished", failure: null, endedAt: sql`now()` }) as const;

/** A row as the page reads it. The check constraint keeps each state's evidence; a row without it is a defect. */
export function latestChangeOf(row: AttemptRow): Effect.Effect<LatestDoorsChange> {
  const { id: attemptId, want } = row;
  const missing = (what: string) => Effect.die(new Error(`Door switch ${attemptId} is ${row.state} without its ${what}.`));
  switch (row.state) {
    case "pending":
      return Effect.succeed({ attemptId, want, state: "pending", requestedAt: row.requestedAt.toISOString() });
    case "running":
      return row.startedAt === null
        ? missing("start time")
        : Effect.succeed({ attemptId, want, state: "running", startedAt: row.startedAt.toISOString(), stage: row.stage });
    case "finished":
      return row.endedAt === null ? missing("end time") : Effect.succeed({ attemptId, want, state: "finished", endedAt: row.endedAt.toISOString() });
    case "failed":
      return row.endedAt === null || row.failure === null
        ? missing("failure")
        : Effect.succeed({ attemptId, want, state: "failed", endedAt: row.endedAt.toISOString(), failure: row.failure, stage: row.stage });
  }
}

/** The Organization's latest switch, whatever its state, as the page reads it. Null before the first. */
const latestChange = Effect.fn("IngressDoors.latest")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [latest] = yield* drizzle.select().from(ingressDoorsAttempt).where(eq(ingressDoorsAttempt.organizationId, organizationId))
    .orderBy(desc(ingressDoorsAttempt.requestedAt), desc(ingressDoorsAttempt.id)).limit(1);
  return latest === undefined ? null : yield* latestChangeOf(latest);
});

/**
 * Whether the Cluster's founder took a token minted with Cloudflare Tunnel chosen, so its line founded with every Door
 * closed. Read from the founding claim, not the founder's completion: the Machine founds as its line says before Cloud
 * hears it finished, and one that failed late may have founded all the same.
 */
const foundedClosed = Effect.fn("IngressDoors.foundedClosed")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [founder] = yield* drizzle.select({ closed: machineEnrollmentToken.ingressClosed })
    .from(organizationPairing)
    .innerJoin(machineEnrollmentToken, eq(machineEnrollmentToken.tokenHash, organizationPairing.founderClaimTokenHash))
    .where(eq(organizationPairing.organizationId, organizationId))
    .limit(1);
  return founder?.closed ?? false;
});

/** The Cluster's ingress as the database holds it: its Cloudflare setup, the latest switch and the Hosted name. */
export const readClusterIngress = Effect.fn("IngressDoors.read")(function* (organizationId: string) {
  const setup = yield* loadCloudflareSetup(organizationId);
  const change = yield* latestChange(organizationId);
  const hosted = yield* loadClusterDomain(organizationId);
  return {
    setup, change, hostedName: hosted?.name ?? null,
    foundedClosed: yield* foundedClosed(organizationId), hasFirstServer: yield* hasFirstServer(organizationId),
  } satisfies ClusterIngressView;
});

/**
 * What one look at the Servers finds: who takes web traffic, which Doors each holds open, and the hostnames published.
 * Null when none answers. Partial when a row wasn't read, or when a Server reads Offline or Unknown: its rows are as it
 * last reported them, so what it serves now is unknown.
 */
export const observeClusterIngress = Effect.fn("IngressDoors.observe")(function* (organizationId: string) {
  const frame = yield* firstRuntimeRows(organizationId).pipe(Effect.catch(() => Effect.succeed(null)));
  return frame === null ? null : observationOf(frame);
});

function observationOf(frame: RuntimeView): ClusterIngressObservation {
  const open = doorsOpenOn(frame);
  const unconfirmed = unconfirmedServers(frame.machines.map(({ machine, membership, heard }) =>
    ({ id: machine.id, membership, building: isBuilding(machine.runtime), unanswered: heard === "unanswered" })));
  return {
    servers: frame.machines.filter(({ machine }) => machine.accepts_ingress)
      .map(({ machine }) => ({ id: machine.id, name: machine.name, doors: [...(open.get(machine.id) ?? [])].sort() })),
    hostnames: publishedOf(frame),
    partial: incompleteKeys(frame, "machine").length > 0 || incompleteKeys(frame, "container").length > 0 || unconfirmed.size > 0,
  };
}

/**
 * The Door set the Cluster declares, as a Server's replica carries it in the enrollment snapshot: null when the Cluster
 * never declared one, runs a Ployz that predates the declaration, or can't be read now. Null is never an empty set.
 */
const declaredDoors = Effect.fn("IngressDoors.declared")(function* (organizationId: string) {
  const observed = yield* observeClusterEnrollment(organizationId).pipe(Effect.scoped, Effect.catch(() => Effect.succeed(null)));
  return observed?.kind === "joined" ? observed.snapshot.doors ?? null : null;
});

/**
 * Whether Cloudflare setup may open only the tunnel. A declared Door set with Public is open. Without Public, or with no
 * declaration but a Cluster founded closed, it is closed when, seen whole, no Server holds the Public Door, whether or not
 * it takes web traffic now. Unknown while a Server isn't seen, since it may hold the ports,
 * or while none takes web traffic yet.
 */
export const closedFounding = Effect.fn("IngressDoors.closedFounding")(function* (organizationId: string) {
  const declared = yield* declaredDoors(organizationId);
  if (declared?.includes("public")) return { kind: "open" } as const;
  if (declared === null && !(yield* foundedClosed(organizationId))) return { kind: "open" } as const;
  const frame = yield* firstRuntimeRows(organizationId).pipe(Effect.catch(() => Effect.succeed(null)));
  if (frame === null) return { kind: "unknown" } as const;
  const seen = observationOf(frame);
  if (seen.partial) return { kind: "unknown" } as const;
  // A declaration without Public is written before the Servers follow it, so a switch that stopped partway leaves
  // Servers holding Public under it. Seen whole, one that does means the handover still has work to do.
  if (publicSpecifiedAnywhere(frame)) return { kind: "open" } as const;
  // The founder may not show yet; until a Server takes web traffic there is nothing to tell the tunnel to.
  if (declared === null && seen.servers.length === 0) return { kind: "unknown" } as const;
  return { kind: "closed" } as const;
});

/** Where a switch to `to` takes generated names from, and to. Nothing before Cloudflare is set up or the Hosted name exists. */
const sourcesOf = (setup: CloudflareSetup | null, hosted: string | null, to: DoorsWant) => {
  const zone = setup?.zone ?? null;
  if (zone === null || hosted === null) return null;
  return to === "tunnel" ? { from: hosted, to: zone } : { from: zone, to: hosted };
};

/**
 * What produced each hostname the Store's Applied State serves, in every Namespace an Environment owns. Behind Cloudflare
 * a custom domain may sit one label under the zone, spelled like a generated name, so what the Servers publish can't
 * tell the two apart, and Working State can't either: a domain removed there is still deployed until the next Deploy.
 */
const knownRoutes = Effect.fn("IngressDoors.known")(function* (organizationId: string) {
  const owned = yield* owners(organizationId);
  const views = yield* Effect.forEach(
    owned,
    ({ project, environment }) => readStore(organizationId, { query: "namespace", environment: { project, environment } }),
    { concurrency: 4 },
  );
  return new Map(views.flatMap((view) => (view.routes ?? []).map((route) => [routeKey(view.namespace, String(route.hostname)), route.kind] as const))) satisfies KnownRoutes;
});

/**
 * One look at the Cluster for a switch to `to`: its setup, Hosted name, what the Servers showed, the moves that follow,
 * the custom domains that stay, and the names under the source that no Deployment accounts for.
 */
const switchSeen = Effect.fn("IngressDoors.seen")(function* (organizationId: string, to: DoorsWant) {
  const setup = yield* loadCloudflareSetup(organizationId);
  const hosted = (yield* loadClusterDomain(organizationId))?.name ?? null;
  const seen = yield* observeClusterIngress(organizationId);
  const sources = sourcesOf(setup, hosted, to);
  if (seen === null || sources === null) return { setup, hosted, seen, moving: [], kept: [], unknown: [], colliding: [] };
  const known = yield* knownRoutes(organizationId);
  const moving = movedHostnames(seen.hostnames, sources.from, sources.to, known);
  return {
    setup,
    hosted,
    seen,
    moving,
    kept: keptHostnames(seen.hostnames, known),
    unknown: unknownHostnames(seen.hostnames, sources.from, known),
    colliding: collidingMoves(moving, known),
  };
});

/** Why a switch can't trust what it saw: a Server that didn't answer, or a published name no Deployment accounts for. */
const unreadGap = ({ seen, unknown }: { readonly seen: ClusterIngressObservation | null; readonly unknown: readonly PublishedHostname[] }) =>
  observationGap(seen) ?? unknownGap(unknown);

/** Why a switch can't go on: what it can't trust, or a move onto a hostname a custom domain holds. */
const switchGap = (looked: Parameters<typeof unreadGap>[0] & { readonly colliding: readonly MovedHostname[] }) =>
  unreadGap(looked) ?? collisionGap(looked.colliding);

/**
 * What switching the Cluster to `to` asks a human: every generated hostname moves between the Hosted domain and the
 * zone, so each one an Environment publishes now is a domain it stops serving. Asked of a CLI or an agent whenever
 * Cloud can name the move, and always, since a switch changes where every address points.
 */
export const switchAsked = Effect.fn("IngressDoors.asked")(function* (organizationId: string, to: DoorsWant) {
  const { setup, hosted, moving, kept } = yield* switchSeen(organizationId, to);
  return {
    subject: `cluster:${organizationId}`,
    action: "ingress.use",
    verb: "set_ingress_doors",
    name: to === "tunnel" ? "to Cloudflare" : "to public ports",
    preview: { to, zone: setup?.zone ?? null, hostedName: hosted, hostnames: moving.map(({ from, to: next }) => ({ from, to: next })), kept },
    effects: moving.map(({ from, namespace, service }) => ({ kind: "removes_domain", name: from, node: from, path: `${namespace}/${service}.managedHostnames` })),
    alwaysAsks: true,
  } satisfies OperationAsked;
});

/**
 * The review before a human confirms: the moves the Servers showed, the custom domains that stay and need their DNS
 * repointed, and why the lists may be short when the Servers didn't all answer.
 */
export const reviewSwitch = Effect.fn("IngressDoors.review")(function* (organizationId: string, to: DoorsWant) {
  const looked = yield* switchSeen(organizationId, to);
  const { setup, hosted, moving, kept } = looked;
  return { moves: moving.map(({ from, to: next }) => ({ from, to: next })), kept, zone: setup?.zone ?? null, hostedName: hosted, gap: switchGap(looked) };
});

/**
 * The full review page's plan: every address the Store holds, deployed or not, with its new name or DNS record, the
 * servers whose ports change, and what redeploys. The gap is the one the switch itself stops on.
 */
export const planDoorsSwitch = Effect.fn("IngressDoors.plan")(function* (organizationId: string, to: DoorsWant) {
  const looked = yield* switchSeen(organizationId, to);
  const addresses = yield* listPublicAddresses(organizationId);
  return planSwitch({
    to, setup: looked.setup, hosted: looked.hosted, addresses,
    servers: looked.seen?.servers.map(({ name }) => name) ?? [], gap: switchGap(looked),
  });
});

const placeOf = ({ project, environment }: { readonly project: string; readonly environment: string }) => `${project}/${environment}`;

/**
 * What each Environment in `redeploys` would run once the Cluster Domain moves to `zone` (the Hosted name when null), as
 * the Store plans the switch's redeploy of it, or the Store's refusal.
 */
const switchPlans = Effect.fn("IngressDoors.switchPlans")(function* (
  organizationId: string, userId: string | null, zone: string | null, redeploys: readonly PlannedRedeploy[],
  access: Pick<ConfigTrusted, "permissions" | "environment"> = {},
) {
  const domains = yield* switchedDomainEvidence(organizationId, zone);
  const plans: { readonly place: string; readonly plan: PlanView }[] = [];
  for (const { project, environment, services } of redeploys) {
    const read = yield* callStore(organizationId, userId, {
      operation: "read", query: { query: "plan", environment: { project, environment }, services: [], reapply: [...services], target: true },
    }, { approval: "not_required", ...access, domains });
    if (!read.ok) return { kind: "refused", message: `${project}/${environment}: ${read.refusal.message}` } as const;
    plans.push({ place: placeOf({ project, environment }), plan: read.value });
  }
  return { kind: "planned", plans } as const;
});

/** Why a Service the switch redeploys can't ship as it runs under the new names, or null when a passkey can sign each. */
const unsignable = (place: string, plan: PlanView) => {
  const unsigned = (plan.unsigned ?? []).filter(({ needs }) => needs !== "rebuild");
  const ruled = unsigned.find(({ needs }) => needs === "rule");
  if (ruled !== undefined) return `${ruled.service} in ${place} deploys from Git, and its automatic deploy rule doesn't approve it under the new addresses. Deploy it, then switch again.`;
  return blocked(unsigned);
};

/** What each Environment a switch redeploys needs signed before it starts: its plan under the new names, and the tap to sign it with. */
export type SwitchTap =
  | { readonly kind: "refused"; readonly message: string }
  | { readonly kind: "ready"; readonly environments: readonly { readonly place: string; readonly plan: PlanView; readonly tap: DeployTap }[] };

/**
 * What a switch to `to` redeploys, planned under the addresses it moves to, for `actor` to sign before it starts. Only
 * Environments with a Service to sign are listed; a switch that redeploys nothing signed lists none.
 */
export const prepareSwitchTap = Effect.fn("IngressDoors.prepareTap")(function* (actor: Actor, organizationSlug: string, to: DoorsWant) {
  const access = yield* requireOperator(actor, organizationSlug);
  const organizationId = access.organization.id;
  const held = { permissions: access.permissions, environment: access.environment };
  const planned = yield* switchScope(organizationId, actor.userId, to, held);
  if (planned.kind !== "planned") return { kind: "refused", message: planned.message } satisfies SwitchTap;
  const environments: { place: string; plan: PlanView; tap: DeployTap }[] = [];
  for (const { place, plan } of planned.plans) {
    const signs = (plan.unsigned ?? []).filter(({ needs }) => needs === "version").map(({ service }) => service);
    const stops = unsignable(place, plan);
    if (stops !== null) return { kind: "refused", message: stops } satisfies SwitchTap;
    if (signs.length === 0) continue;
    const [project = "", environment = ""] = place.split("/");
    const parents = callStore(organizationId, actor.userId, {
      operation: "read", query: { query: "parent", environment: { project, environment }, services: signs },
    }, { approval: "not_required", ...held }).pipe(Effect.map((read) => read.ok ? read.value.services : {}));
    const tap = yield* gate(actor.userId, organizationId, Effect.succeed(Object.values(plan.pins ?? {})), { namespace: plan.namespace, parents, needs: SIGNS });
    if (tap.kind === "refused") return { kind: "refused", message: tap.message } satisfies SwitchTap;
    environments.push({ place, plan, tap });
  }
  return { kind: "ready", environments } satisfies SwitchTap;
});

/**
 * What a switch to `want` redeploys, as the Servers show the names it moves now, each Environment planned under the
 * addresses it moves to, or why it can't redeploy them. A `gap` is what the switch can't trust yet, which the run
 * itself stops on once it looks again with both Doors open. Read before any Door opens.
 */
const switchScope = Effect.fn("IngressDoors.switchScope")(function* (
  organizationId: string, userId: string | null, want: DoorsWant, access: Pick<ConfigTrusted, "permissions" | "environment"> = {},
) {
  const looked = yield* switchSeen(organizationId, want);
  const gap = switchGap(looked);
  if (gap !== null) return { kind: "gap", message: gap } as const;
  const { environments, left } = yield* scopeOf(organizationId, looked.moving);
  const [orphan] = left;
  if (orphan !== undefined) return { kind: "refused", message: orphanWords(orphan) } as const;
  return yield* switchPlans(organizationId, userId, want === "tunnel" ? looked.setup?.zone ?? null : null, environments, access);
});

/** What a switch to `want` redeploys that a Server would run only signed, by Environment, or why it can't redeploy it. */
export const switchSigns = Effect.fn("IngressDoors.signs")(function* (organizationId: string, want: DoorsWant) {
  const planned = yield* switchScope(organizationId, null, want);
  if (planned.kind === "gap") return { kind: "signs", signs: [] } as const;
  if (planned.kind === "refused") return planned;
  const signs: { readonly place: string; readonly service: string }[] = [];
  for (const { place, plan } of planned.plans) {
    const stops = unsignable(place, plan);
    if (stops !== null) return { kind: "refused", message: stops } as const;
    for (const { needs, service } of plan.unsigned ?? []) if (needs === "version") signs.push({ place, service });
  }
  return { kind: "signs", signs } as const;
});

/** Why the switch can't redeploy what it moves with what `signed` carries, such as a Service deployed since the review or a switch no one reviewed. */
const unsignedNow = Effect.fn("IngressDoors.unsignedNow")(function* (organizationId: string, want: DoorsWant, signed: SwitchSigned) {
  const read = yield* switchSigns(organizationId, want);
  if (read.kind === "refused") return read.message;
  const missing = read.signs.find(({ place, service }) => !(signed[place] ?? []).some((version) => versionService(version) === service));
  return missing === undefined ? null : `Nothing signed ${missing.service} in ${missing.place} under its new address, so the switch didn't start. Switch again.`;
});

const enqueueSwitch = (row: AttemptRow, delivery: "await" | "detach") =>
  enqueueEvent(ingressDoorsRequested.create({ attemptId: row.id, organizationId: row.organizationId }), delivery);

/**
 * Ask for a switch of the Cluster's web traffic. Its row is written with its run's event, under the lock Cloudflare
 * setup's write takes, so the switch reads the setup it will move. A request while a switch the same way is active
 * joins it (`joined`); one the other way is refused, since the running switch is still moving every address.
 * A caller whose own work must not outlive its commit on a slow send passes `detach`: the sweep sends what the send misses.
 */
export const requestDoorsSwitch = Effect.fn("IngressDoors.request")(function* (
  input: {
    readonly organizationId: string; readonly userId: string | null; readonly to: DoorsWant; readonly delivery?: "await" | "detach";
    /** The versions the person signed for what the switch redeploys. */
    readonly signed?: SwitchSigned;
  },
) {
  const { organizationId } = input;
  const database = yield* Database;
  return yield* database.transaction(Effect.gen(function* () {
    yield* lockIngressRows(organizationId);
    const active = yield* activeDoorsAttempt(organizationId);
    if (active !== null && active.want !== input.to) {
      return yield* new Conflict({ userFacing: true, message: `A switch to ${wantWords(active.want)} is under way. Wait for it to finish, then switch again.` });
    }
    if (active !== null) return { change: yield* latestChangeOf(active), joined: true };
    const setup = yield* loadCloudflareSetup(organizationId);
    const problem = switchProblem(setup, input.to, yield* latestChange(organizationId));
    if (problem !== null) return yield* new Conflict({ userFacing: true, message: problem });
    const { drizzle } = yield* Database;
    const [inserted] = yield* drizzle.insert(ingressDoorsAttempt).values({
      id: randomUUID(), organizationId, requestedByUserId: input.userId, want: input.to, signed: input.signed ?? {},
    }).returning();
    if (inserted === undefined) return yield* Effect.die(new Error("The switch row was not written."));
    yield* enqueueSwitch(inserted, input.delivery ?? "await");
    return { change: yield* latestChangeOf(inserted), joined: false };
  }));
});

/** Bind the run to its pending row, so only it may claim and end the row. A row no longer pending is settled: the run does nothing. */
export const bindDoorsRun = Effect.fn("IngressDoors.bind")(function* (request: DoorsRequest, runId: string) {
  const { drizzle } = yield* Database;
  const [bound] = yield* drizzle.update(ingressDoorsAttempt).set({ inngestRunId: runId }).where(and(
    eq(ingressDoorsAttempt.id, request.attemptId),
    eq(ingressDoorsAttempt.organizationId, request.organizationId),
    eq(ingressDoorsAttempt.state, "pending"),
    or(isNull(ingressDoorsAttempt.inngestRunId), eq(ingressDoorsAttempt.inngestRunId, runId)),
  )).returning({ id: ingressDoorsAttempt.id });
  if (bound !== undefined) return { kind: "bound" } as const;
  const [row] = yield* drizzle.select({ state: ingressDoorsAttempt.state, organizationId: ingressDoorsAttempt.organizationId })
    .from(ingressDoorsAttempt).where(eq(ingressDoorsAttempt.id, request.attemptId));
  if (row === undefined || row.organizationId !== request.organizationId) return yield* new NotFound({ message: "The switch was not found." });
  return { kind: "settled", state: row.state } as const;
});

const stateOf = Effect.fn("IngressDoors.stateOf")(function* (attemptId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ state: ingressDoorsAttempt.state }).from(ingressDoorsAttempt).where(eq(ingressDoorsAttempt.id, attemptId));
  if (row === undefined) return yield* new NotFound({ message: "The switch was not found." });
  return { attemptId, state: row.state } satisfies DoorsRunReply;
});

/** What a switch that stopped says: the Engine's own refusal when a Server gave one, the Store's when its redeploy was refused. */
const failureWords = (error: { readonly _tag: string }) => {
  if (error instanceof PloyzProviderError || error instanceof ServerLacks) return refusalWords(error);
  if (error instanceof StoreRefused) return error.message;
  return "Your servers didn't answer.";
};

const openSession = Effect.fn("IngressDoors.openSession")(function* (organizationId: string) {
  const session = yield* (yield* OrganizationRuntime).open(organizationId);
  return session.status === "connected" ? session.connected : null;
});

/** The Deployment's status once it is no longer in flight. The switch's own time limit bounds the wait. */
const deploymentEnd = (organizationId: string, id: string) =>
  readStore(organizationId, { query: "deployment", id }).pipe(
    Effect.repeat({ schedule: Schedule.spaced("2 seconds"), while: (view) => view.in_flight }),
    Effect.map((view) => view.status),
  );

/**
 * A move onto a hostname a custom domain holds, as the Servers and the Store show it before any Door opens. The switch
 * ends there: it would flip the source and be refused on its route IDs at the redeploy. Looked for before the Doors
 * open, not after, since a refusal with both open and the source unmoved can't be walked back from public ports.
 */
const blockedNow = Effect.fn("IngressDoors.blocked")(function* (organizationId: string, want: DoorsWant) {
  return collisionGap((yield* switchSeen(organizationId, want)).colliding);
});

/**
 * The generated names a switch to `want` moves, read while both Doors are open, or why Cloud can't tell: a Server
 * that didn't answer may publish a name the switch would otherwise leave behind, and a name no Deployment accounts for
 * may be either kind, so the switch stops before its source moves.
 */
const movingNow = Effect.fn("IngressDoors.moving")(function* (organizationId: string, want: DoorsWant) {
  const looked = yield* switchSeen(organizationId, want);
  const gap = unreadGap(looked);
  return gap === null ? { moves: looked.moving } : { failure: gap };
});

/** The Environments a switch redeploys for `moving`, with the Services publishing a moved name, and the moves none owns. */
const scopeOf = Effect.fn("IngressDoors.scope")(function* (organizationId: string, moving: readonly MovedHostname[]) {
  if (moving.length === 0) return { environments: [], left: [] };
  const owned = yield* owners(organizationId);
  const named = yield* Effect.forEach([...new Set(moving.map(({ namespace }) => namespace))], (namespace) => {
    const owner = owned.find((candidate) => candidate.namespace === namespace);
    if (owner === undefined) return Effect.succeed(null);
    return readStore(organizationId, { query: "namespace", environment: { project: owner.project, environment: owner.environment } })
      .pipe(Effect.map((view) => [namespace, view.services] as const));
  });
  return redeployScope(moving, owned, new Map(named.filter((entry) => entry !== null)));
});

const orphanWords = ({ from, namespace, service }: MovedHostname) =>
  `${from} is served by ${namespace}/${service}, which Ployz Cloud can't redeploy. Remove it, then switch again.`;

const redeployMoving = Effect.fn("IngressDoors.redeploy")(function* (organizationId: string, moving: readonly MovedHostname[], signed: SwitchSigned) {
  if (moving.length === 0) return null;
  const { environments, left } = yield* scopeOf(organizationId, moving);
  const [orphan] = left;
  if (orphan !== undefined) return orphanWords(orphan);
  const ports: RedeployPorts<RedeployError, RedeployServices> = {
    reapply: ({ project, environment, services }) => Effect.gen(function* () {
      const id = randomUUID();
      const shipping = new Set(services);
      const versions = (signed[placeOf({ project, environment })] ?? []).filter((version) => shipping.has(versionService(version) ?? ""));
      const admission = yield* callStore(organizationId, null, { operation: "write", command: {
        command: "admit", admit: "reapply", id, environment: { project, environment }, services: [...services], message: null, versions,
      } });
      return admission.ok ? { id } : { refused: admission.refusal.message };
    }),
    ended: (id) => deploymentEnd(organizationId, id),
    observe: () => observeClusterIngress(organizationId),
  };
  return yield* redeployMoved(moving, environments, ports);
});

type Admission = ReturnType<typeof callStore>;
type Observation = ReturnType<typeof observeClusterIngress>;
type Ending = ReturnType<typeof deploymentEnd>;
type RedeployError = Effect.Error<Admission> | Effect.Error<Ending> | Effect.Error<Observation>;
type RedeployServices = Effect.Services<Admission> | Effect.Services<Ending> | Effect.Services<Observation>;

const applySwitch = Effect.fn("IngressDoors.apply")(function* (session: PloyzSession, request: DoorsRequest, runId: string, want: DoorsWant, signed: SwitchSigned) {
  const database = yield* Database;
  const { drizzle } = database;
  const owned = and(eq(ingressDoorsAttempt.id, request.attemptId), eq(ingressDoorsAttempt.inngestRunId, runId));
  const founding = want === "tunnel" ? yield* closedFounding(request.organizationId) : { kind: "open" } as const;
  if (founding.kind === "unknown") return { ok: false, failure: "Some servers didn't answer. Switch again once they all do." } as const;
  return yield* runSwitch(want, {
    open: (doors) => session.setIngressDoors(doors),
    at: (stage) => drizzle.update(ingressDoorsAttempt).set({ stage }).where(owned).pipe(Effect.asVoid),
    // Under the lock removal takes to fail this attempt, and only while the attempt is still running: a switch that a
    // removal ended must not move the row of the Cluster set up after it.
    flip: () => database.transaction(Effect.gen(function* () {
      yield* lockIngressRows(request.organizationId);
      const { drizzle } = yield* Database;
      const [flipped] = yield* drizzle.update(organizationCloudflareIngress).set({ state: want === "tunnel" ? "active" : "left", updatedAt: sql`now()` })
        .where(and(
          eq(organizationCloudflareIngress.organizationId, request.organizationId),
          exists(drizzle.select({ one: sql`1` }).from(ingressDoorsAttempt).where(and(owned, eq(ingressDoorsAttempt.state, "running")))),
        )).returning({ organizationId: organizationCloudflareIngress.organizationId });
      return flipped === undefined ? "The Cluster was removed." : null;
    })).pipe(Effect.orDie),
    blocked: () => Effect.gen(function* () {
      return (yield* blockedNow(request.organizationId, want)) ?? (yield* unsignedNow(request.organizationId, want, signed));
    }),
    moving: () => movingNow(request.organizationId, want),
    redeploy: (moves) => redeployMoving(request.organizationId, moves, signed),
  }, founding.kind === "closed");
});

/**
 * Switch once. The row is claimed (`running`) right before the Engine is asked and ended with its answer right after, in
 * one step: a retry that finds it running knows the Engine may have been asked, closes it failed and never asks again.
 * A switch left half done is finished by asking again, since every Door set is idempotent.
 */
export const executeDoorsOnce = Effect.fn("IngressDoors.execute")(function* (request: DoorsRequest, runId: string) {
  const { drizzle } = yield* Database;
  const owned = and(eq(ingressDoorsAttempt.id, request.attemptId), eq(ingressDoorsAttempt.inngestRunId, runId));
  const current = yield* stateOf(request.attemptId);
  if (current.state === "running") {
    yield* drizzle.update(ingressDoorsAttempt).set(failed("The switch stopped partway. Switch again to finish it."))
      .where(and(owned, eq(ingressDoorsAttempt.state, "running")));
    return yield* stateOf(request.attemptId);
  }
  if (current.state !== "pending") return current;
  const [row] = yield* drizzle.select({ want: ingressDoorsAttempt.want, signed: ingressDoorsAttempt.signed }).from(ingressDoorsAttempt).where(eq(ingressDoorsAttempt.id, request.attemptId));
  if (row === undefined) return yield* new NotFound({ message: "The switch was not found." });
  const session = yield* openSession(request.organizationId);
  const [claimed] = yield* drizzle.update(ingressDoorsAttempt).set({ state: "running", startedAt: sql`now()` })
    .where(and(owned, eq(ingressDoorsAttempt.state, "pending"))).returning({ id: ingressDoorsAttempt.id });
  if (claimed === undefined) return yield* stateOf(request.attemptId);
  const end = session === null
    ? failed(SERVERS_UNANSWERED_MESSAGE)
    : yield* applySwitch(session, request, runId, row.want, row.signed).pipe(
      Effect.map((ended) => ended.ok ? finished() : failed(ended.failure)),
      Effect.catch((error) => Effect.succeed(failed(failureWords(error)))),
      Effect.catchDefect((defect) => Effect.as(Effect.logError("Door switch died", defect), failed("The switch stopped partway. Switch again to finish it."))),
      Effect.timeoutOrElse({ duration: DOORS_RUNNING_LIMIT_MS, orElse: () => Effect.succeed(failed("Your servers didn't answer in time. Switch again to finish.")) }),
    );
  const [written] = yield* drizzle.update(ingressDoorsAttempt).set(end)
    .where(and(owned, eq(ingressDoorsAttempt.state, "running"))).returning({ state: ingressDoorsAttempt.state })
    .pipe(Effect.retry({ times: 4, schedule: Schedule.exponential("500 millis") }));
  return written === undefined ? yield* stateOf(request.attemptId) : { attemptId: request.attemptId, state: written.state };
}, Effect.scoped);

const RUN_ENDS = {
  failure: { pending: "The switch never started. Try again.", running: "The switch stopped partway. Switch again to finish it." },
  cancellation: { pending: "The switch was cancelled before it started.", running: "The switch was cancelled partway. Switch again to finish it." },
} as const satisfies Record<string, Record<"pending" | "running", string>>;

/** A run that failed for good or was cancelled must not leave its row active. How many rows this call ended. */
export const closeDoorsRun = Effect.fn("IngressDoors.closeRun")(function* (runId: string, reason: keyof typeof RUN_ENDS, attemptId?: string) {
  const { drizzle } = yield* Database;
  const { pending, running } = RUN_ENDS[reason];
  const unbound = attemptId === undefined ? undefined : and(
    eq(ingressDoorsAttempt.id, attemptId),
    eq(ingressDoorsAttempt.state, "pending"),
    or(isNull(ingressDoorsAttempt.inngestRunId), eq(ingressDoorsAttempt.inngestRunId, runId)),
  );
  const rows = yield* drizzle.update(ingressDoorsAttempt).set({
    state: "failed",
    failure: sql<string>`case when ${ingressDoorsAttempt.state} = 'pending' then ${pending} else ${running} end`,
    endedAt: sql`now()`,
  }).where(or(and(eq(ingressDoorsAttempt.inngestRunId, runId), inArray(ingressDoorsAttempt.state, ACTIVE_STATES)), unbound))
    .returning({ id: ingressDoorsAttempt.id });
  return rows.length;
});

/** The hourly sweep: a request no run picked up in time never starts; a switch running past its limit lost its run. */
export const closeStaleDoors = Effect.fn("IngressDoors.closeStale")(function* () {
  const { drizzle } = yield* Database;
  const lost = yield* drizzle.update(ingressDoorsAttempt).set(failed(RUN_ENDS.failure.running))
    .where(and(eq(ingressDoorsAttempt.state, "running"), lt(ingressDoorsAttempt.startedAt, sql`${checkedNow()} - make_interval(secs => ${2 * DOORS_RUNNING_LIMIT_MS / 1000})`)))
    .returning({ id: ingressDoorsAttempt.id });
  const unstarted = yield* drizzle.update(ingressDoorsAttempt).set(failed(RUN_ENDS.failure.pending))
    .where(and(eq(ingressDoorsAttempt.state, "pending"), lt(ingressDoorsAttempt.requestedAt, sql`${checkedNow()} - make_interval(secs => ${DOORS_PENDING_LIMIT_MS / 1000})`)))
    .returning({ id: ingressDoorsAttempt.id });
  return { unstarted: unstarted.length, lost: lost.length };
});
