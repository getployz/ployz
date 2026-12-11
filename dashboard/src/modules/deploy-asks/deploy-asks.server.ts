import "@tanstack/react-start/server-only";
import type { DiffView, EnvironmentRef } from "@ployz/sdk";
import { and, desc, eq, inArray, isNull, sql } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { refusal, type StoreRefusal } from "#/lib/refusal";
import { Uuid } from "#/lib/schema";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { readStore } from "#/modules/config-store/config-store.server";
import { askedText, type Asker, type DeployAskReason, settledText, type Standing, stagedAs, standing } from "#/modules/deploy-asks/deploy-ask";
import { stagingAgent } from "#/modules/deploy-asks/staging-agent";
import { type DeployAskRow, deployAsks } from "#/modules/deploy-asks/tables";
import type { Caller } from "#/modules/identity/actor";
import { approvalUrl } from "#/modules/proposals/proposal-link.server";
import { AppConfig } from "#/server/config.server";
import { Database } from "#/server/database.server";

export type DeployLinked = { readonly proposal_id: string; readonly status: "presented" | "approved"; readonly url: string; readonly message: string };

type Place = { readonly project: string; readonly environment: string };

export type AskAnswer = { readonly refused: StoreRefusal } | { readonly linked: DeployLinked };
const answer = (asked: AskAnswer) => asked;

const placeOf = Effect.fn("DeployAsks.placeOf")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [place] = yield* drizzle.execute<Place>(sql`
    select p.name as project, e.name as environment
    from config_environment e join config_project p on p.id = e.project_id
    where e.id = ${environmentId} and p.organization_id = ${organizationId}`, "objects");
  return place ?? null;
});

const refOf = (place: Place): EnvironmentRef => ({ project: place.project, environment: place.environment });

const askerOf = (row: Pick<DeployAskRow, "askedByUserId" | "client" | "via">): Asker =>
  ({ user: row.askedByUserId ?? "", client: row.client, via: row.via });

const unix = (date: Date) => Math.floor(date.getTime() / 1000);

const counts = (view: DiffView, asker: Asker) => {
  const own = (view.staged_by ?? []).filter((row) => row.path !== undefined && stagedAs(row.by, asker)).length;
  return { own, others: Math.max(0, view.total_count - own) };
};

const stand = Effect.fn("DeployAsks.stand")(function* (row: DeployAskRow) {
  const place = yield* placeOf(row.organizationId, row.environmentId);
  if (row.settled !== null) return { row, place, standing: recorded(row), view: null };
  if (place === null) return { row, place, standing: yield* settle(row, { status: "discarded", by: null, at: null }), view: null };
  const view = yield* readStore(row.organizationId, { query: "diff", environment: refOf(place) }).pipe(Effect.catch(() => Effect.succeed(null)));
  const deployments = yield* readStore(row.organizationId, { query: "deployments", environment: refOf(place), cursor: null, limit: 20 }).pipe(
    Effect.catch(() => Effect.succeed(null)),
  );
  if (view === null || deployments === null) return { row, place, standing: { status: "waiting", count: row.keys.length } satisfies Standing, view };
  const now = standing({ id: row.id, keys: row.keys, asker: askerOf(row), after: row.afterNumber, upload: row.upload !== null }, view.staged_by ?? [], deployments.deployments, view.total_count);
  return { row, place, standing: now.status === "waiting" ? now : yield* settle(row, now), view };
});

const recorded = (row: DeployAskRow): Standing =>
  row.settled === "deployed" && row.deploymentId !== null
    ? { status: "deployed", deployment: { id: row.deploymentId, number: row.deploymentNumber, admitted_by: row.settledBy, admitted_at: unix(row.settledAt ?? row.createdAt) } }
    : { status: "discarded", by: row.settledBy, at: row.settledAt === null ? null : unix(row.settledAt) };

const settle = Effect.fn("DeployAsks.settle")(function* (row: DeployAskRow, settled: Exclude<Standing, { status: "waiting" }>) {
  const { drizzle } = yield* Database;
  const at = settled.status === "deployed" ? settled.deployment.admitted_at : settled.at ?? unix(new Date());
  yield* drizzle.update(deployAsks).set({
    settled: settled.status,
    settledAt: new Date(at * 1000),
    settledBy: settled.status === "deployed" ? settled.deployment.admitted_by : settled.by,
    deploymentId: settled.status === "deployed" ? settled.deployment.id : null,
    deploymentNumber: settled.status === "deployed" ? settled.deployment.number : null,
  }).where(and(eq(deployAsks.organizationId, row.organizationId), eq(deployAsks.id, row.id), isNull(deployAsks.settled)));
  return settled;
});

const readAsk = Effect.fn("DeployAsks.read")(function* (organizationId: string, id: string) {
  if (!Schema.is(Uuid)(id)) return undefined;
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select().from(deployAsks).where(and(eq(deployAsks.organizationId, organizationId), eq(deployAsks.id, id))).limit(1);
  return row;
});

const ownedBy = (row: DeployAskRow, caller: Caller) =>
  row.askedByUserId === caller.userId && row.credentialKind === caller.credential.kind && row.credentialId === caller.credential.id;

const linkOf = Effect.fn("DeployAsks.link")(function* (caller: Caller, id: string) {
  const { app } = yield* AppConfig;
  return approvalUrl(app.url, caller.organization.slug, id);
});

export const askDeploy = Effect.fn("DeployAsks.ask")(function* (
  caller: Caller, command: AdmitDeploy, place: { readonly id: string; readonly project: string; readonly name: string }, reason: DeployAskReason,
) {
  const [picked] = Object.keys(command.at ?? {});
  if (picked !== undefined) {
    return answer({ refused: refusal("conflict", `Not deployed: a person picks a commit to deploy. Ask them to open ${picked}'s Source menu in ${place.project}/${place.name} and choose Deploy a version.`) });
  }
  const agent = stagingAgent(caller) ?? { client: "Agent", via: "cli" as const };
  const asker: Asker = { user: caller.userId, client: agent.client, via: agent.via };
  const view = yield* readStore(caller.organization.id, { query: "diff", environment: { project: place.project, environment: place.name } }).pipe(
    Effect.catch(() => Effect.succeed(null)),
  );
  const newest = yield* readStore(caller.organization.id, { query: "deployments", environment: { project: place.project, environment: place.name }, cursor: null, limit: 1 }).pipe(
    Effect.map((listed) => listed.latest?.number ?? null),
    Effect.catch(() => Effect.succeed(null)),
  );
  const keys = (view?.staged_by ?? []).flatMap((row) => row.path !== undefined && stagedAs(row.by, asker) ? [{ key: row.key, at: row.at }] : []);
  if (view !== null && view.total_count === 0 && command.upload == null) {
    return answer({ refused: refusal("conflict", `Nothing is staged in ${place.project}/${place.name}, so nothing waits for a person. Nothing deployed.`) });
  }
  const database = yield* Database;
  const inserted = yield* database.transaction(Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const [row] = yield* drizzle.insert(deployAsks).values({
      id: command.id,
      organizationId: caller.organization.id,
      environmentId: place.id,
      askedByUserId: caller.userId,
      credentialKind: caller.credential.kind,
      credentialId: caller.credential.id,
      client: asker.client,
      via: asker.via,
      reason,
      keys,
      upload: command.upload ?? null,
      services: command.services ?? [],
      message: command.message ?? null,
      afterNumber: newest,
    }).onConflictDoNothing().returning({ id: deployAsks.id });
    if (row !== undefined && command.upload != null) yield* replaceWaitingUploads(caller.organization.id, place.id, command.id);
    return row !== undefined;
  }));
  if (!inserted) return yield* askedAgain(caller, command);
  const own = view === null ? { own: keys.length, others: 0 } : counts(view, asker);
  const url = yield* linkOf(caller, command.id);
  return answer({
    linked: {
      proposal_id: command.id, status: "presented", url,
      message: askedText({ count: own.own, others: own.others, place: `${place.project}/${place.name}`, environment: place.name, reason, url, upload: command.upload != null }),
    },
  });
});

export const askedAgain = Effect.fn("DeployAsks.again")(function* (caller: Caller, command: Pick<AdmitDeploy, "id">) {
  const row = yield* readAsk(caller.organization.id, command.id);
  if (row === undefined) return null;
  if (!ownedBy(row, caller)) return answer({ refused: refusal("conflict", "A different deploy already waits under this ID. Nothing deployed.") });
  const stood = yield* stand(row);
  const url = yield* linkOf(caller, row.id);
  const place = stood.place === null ? "this Environment" : `${stood.place.project}/${stood.place.environment}`;
  if (stood.standing.status === "discarded") return answer({ refused: refusal("conflict", settledText(stood.standing, { count: row.keys.length, place })) });
  if (stood.standing.status === "deployed") {
    return answer({ linked: { proposal_id: row.id, status: "approved", url, message: `${settledText(stood.standing, { count: row.keys.length, place })} Follow ${row.id} for the deploy.` } });
  }
  const own = stood.view === null ? { own: stood.standing.count, others: 0 } : counts(stood.view, askerOf(row));
  return answer({
    linked: {
      proposal_id: row.id, status: "presented", url,
      message: askedText({ count: own.own, others: own.others, place, environment: stood.place?.environment ?? "", reason: row.reason, url, upload: row.upload !== null }),
    },
  });
});

export const askStanding = Effect.fn("DeployAsks.standing")(function* (caller: Caller, id: string) {
  const row = yield* readAsk(caller.organization.id, id);
  if (row === undefined || !ownedBy(row, caller)) return undefined;
  const stood = yield* stand(row);
  const place = stood.place === null ? "this Environment" : `${stood.place.project}/${stood.place.environment}`;
  const count = row.keys.length;
  switch (stood.standing.status) {
    case "waiting": return { status: "presented" as const, reason: null };
    case "deployed": return { status: "approved" as const, reason: settledText(stood.standing, { count, place }), deployment_id: stood.standing.deployment.id };
    case "discarded": return { status: "denied" as const, reason: row.settled === "replaced" ? "A newer deploy with its own upload replaced it." : settledText(stood.standing, { count, place }) };
  }
});

export type WaitingAsk = {
  readonly id: string;
  readonly environmentId: string;
  readonly project: string;
  readonly environment: string;
  readonly asker: Asker;
  readonly reason: DeployAskReason;
  readonly askedAt: string;
  readonly count: number;
  readonly upload: boolean;
};

const replaceWaitingUploads = Effect.fn("DeployAsks.replaceUploads")(function* (organizationId: string, environmentId: string, keepId: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.update(deployAsks).set({ settled: "replaced", settledAt: sql`now()` }).where(and(
    eq(deployAsks.organizationId, organizationId), eq(deployAsks.environmentId, environmentId), isNull(deployAsks.settled),
    sql`${deployAsks.upload} is not null`, sql`${deployAsks.id} <> ${keepId}`,
  ));
});

export const waitingAsks = Effect.fn("DeployAsks.waiting")(function* (organizationId: string, environmentId?: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select().from(deployAsks)
    .where(and(eq(deployAsks.organizationId, organizationId), isNull(deployAsks.settled), environmentId === undefined ? undefined : eq(deployAsks.environmentId, environmentId)))
    .orderBy(desc(deployAsks.createdAt));
  const waiting: WaitingAsk[] = [];
  for (const row of rows) {
    const stood = yield* stand(row);
    if (stood.standing.status !== "waiting" || stood.place === null) continue;
    waiting.push({
      id: row.id, environmentId: row.environmentId, project: stood.place.project, environment: stood.place.environment,
      asker: askerOf(row), reason: row.reason, askedAt: row.createdAt.toISOString(), count: stood.standing.count, upload: row.upload !== null,
    });
  }
  return waiting;
});

export const settleAsks = (organizationId: string) => waitingAsks(organizationId).pipe(Effect.asVoid);

export const waitingUpload = Effect.fn("DeployAsks.waitingUpload")(function* (organizationId: string, environmentId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ id: deployAsks.id, upload: deployAsks.upload, services: deployAsks.services, message: deployAsks.message }).from(deployAsks)
    .where(and(eq(deployAsks.organizationId, organizationId), eq(deployAsks.environmentId, environmentId), isNull(deployAsks.settled), sql`${deployAsks.upload} is not null`, sql`${deployAsks.services} is not null`))
    .orderBy(desc(deployAsks.createdAt)).limit(1);
  return row === undefined || row.upload === null || row.services === null ? null : { id: row.id, upload: row.upload, services: row.services, message: row.message };
});

export const dismissAsks = Effect.fn("DeployAsks.dismiss")(function* (organizationId: string, environmentId: string, ids: readonly string[], by: string) {
  if (ids.length === 0) return;
  const { drizzle } = yield* Database;
  yield* drizzle.update(deployAsks).set({ settled: "discarded", settledAt: sql`now()`, settledBy: by }).where(and(
    eq(deployAsks.organizationId, organizationId), eq(deployAsks.environmentId, environmentId), isNull(deployAsks.settled), inArray(deployAsks.id, [...ids]),
  ));
});

export const heldAskUploads = Effect.fn("DeployAsks.heldUploads")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const rows = yield* drizzle.select({ id: deployAsks.id }).from(deployAsks)
    .where(and(eq(deployAsks.organizationId, organizationId), isNull(deployAsks.settled), sql`${deployAsks.upload} is not null`));
  return new Set(rows.map((row) => row.id));
});

const askTitle = (count: number, upload: boolean) => count > 0 ? `Deploy ${count} change${count === 1 ? "" : "s"}` : upload ? "Deploy an upload" : "Deploy staged changes";

export const askView = Effect.fn("DeployAsks.view")(function* (organizationId: string, id: string) {
  const row = yield* readAsk(organizationId, id);
  if (row === undefined) return undefined;
  const stood = yield* stand(row);
  const place = stood.place === null ? null : `${stood.place.project}/${stood.place.environment}`;
  const status = stood.standing.status === "waiting" ? "presented" as const : stood.standing.status === "deployed" ? "approved" as const : "denied" as const;
  const reason = stood.standing.status === "waiting" ? null : settledText(stood.standing, { count: row.keys.length, place: place ?? "this Environment" });
  return {
    id: row.id, status, reason, place,
    title: askTitle(stood.standing.status === "waiting" ? stood.standing.count : row.keys.length, row.upload !== null),
    deployment: stood.standing.status === "deployed" ? stood.standing.deployment.number : null,
    deployment_id: stood.standing.status === "deployed" ? stood.standing.deployment.id : null,
  };
});

export const ownAskView = Effect.fn("DeployAsks.ownView")(function* (caller: Caller, id: string) {
  const row = yield* readAsk(caller.organization.id, id);
  if (row === undefined || !ownedBy(row, caller)) return undefined;
  const view = yield* askView(caller.organization.id, id);
  if (view === undefined) return undefined;
  const { app } = yield* AppConfig;
  return { ...view, url: approvalUrl(app.url, caller.organization.slug, id) };
});

export const waitingAskList = Effect.fn("DeployAsks.waitingList")(function* (caller: Pick<Caller, "organization" | "userId">) {
  return (yield* waitingAsks(caller.organization.id)).map((ask) => ({
    id: ask.id,
    at: `${ask.project}/${ask.environment}`,
    steps: [askTitle(ask.count, ask.upload)],
    yours: ask.asker.user === caller.userId,
    asked_at: ask.askedAt,
  }));
});
