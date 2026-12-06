import "@tanstack/react-start/server-only";
import type { ConfigCommand, EnvironmentAsks, EnvironmentRef } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import { commandEnvironment } from "#/modules/config-store/store.contract";
import type { Caller } from "#/modules/identity/actor";
import { type Asks, decide, type Decision, kindOf, type OrganizationAsks, type Place, storeChange, type Who } from "#/modules/policy/decide";
import { organizationAsks } from "#/modules/policy/tables";
import { Database } from "#/server/database.server";
import { Forbidden } from "#/server/public-error";

export const organizationAsksOf = Effect.fn("Policy.organizationAsks")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({
    serverRemovals: organizationAsks.serverRemovals,
    agentDeploys: organizationAsks.agentDeploys,
    destructiveDeploys: organizationAsks.destructiveDeploys,
  }).from(organizationAsks).where(eq(organizationAsks.organizationId, organizationId)).limit(1);
  return row ?? { serverRemovals: "ask", agentDeploys: "ask", destructiveDeploys: "ask" } satisfies OrganizationAsks;
}, Effect.orDie);

export const serverRemovals = Effect.fn("Policy.serverRemovals")(function* (organizationId: string) {
  return (yield* organizationAsksOf(organizationId)).serverRemovals;
});

export const setOrganizationAsks = Effect.fn("Policy.setOrganizationAsks")(function* (caller: Caller, change: Partial<OrganizationAsks>) {
  const decision = decide({ ...caller, support: null }, "environments:approvals");
  if (decision.effect === "deny") return yield* new Forbidden({ message: decision.reason, userFacing: true });
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationAsks)
    .values({ organizationId: caller.organization.id, ...change, changedByUserId: caller.userId })
    .onConflictDoUpdate({ target: organizationAsks.organizationId, set: { ...change, changedByUserId: caller.userId, updatedAt: sql`now()` } });
  return yield* organizationAsksOf(caller.organization.id);
});

export const resolveAsks = (organization: OrganizationAsks, environment: EnvironmentAsks | undefined): Asks => ({
  agent_deploys: environment?.agent_deploys ?? organization.agentDeploys,
  destructive_deploys: environment?.destructive_deploys ?? organization.destructiveDeploys,
});

const NO_REF = { project: null, environment: null };

const landing = Effect.fn("Policy.landing")(function* (organizationId: string, command: ConfigCommand) {
  const store = yield* cloudStore;
  const listed = (project: string, only?: string) => storeTry(() => store.read(organizationId, { query: "environments", project })).pipe(
    Effect.map((found) => found.environments.filter((environment) => only === undefined || environment.id === only)),
  );
  const at = (environment: EnvironmentRef) => storeTry(() => store.read(organizationId, { query: "namespace", environment })).pipe(
    Effect.flatMap((found) => listed(found.environment.project, found.environment.id)),
  );
  const ofDeployment = (id: string) => storeTry(() => store.read(organizationId, { query: "deployment", id })).pipe(
    Effect.flatMap((found) => listed(found.environment.project, found.environment.id)),
  );
  switch (command.command) {
    case "sync":
      return yield* at(command.into);
    case "cancel":
      return yield* ofDeployment(command.deployment);
    case "remove":
      if (command.environment !== undefined && command.environment !== null) return yield* at({ project: command.project, environment: command.environment });
      return yield* listed(command.project);
    case "admit":
      if (command.admit === "retry") return yield* ofDeployment(command.deployment);
      return yield* at(command.environment ?? NO_REF);
    default:
      return yield* at(commandEnvironment(command) ?? NO_REF);
  }
});

const weight = (decision: Decision) => {
  if (decision.effect === "deny") return 3;
  if (decision.effect === "ask") return decision.destroys === true ? 1 : 2;
  return 0;
};

/**
 * What `who`'s Store `command` gets, with `facts` about where it lands; null for a write that is no change. An agent's
 * is weighed in every Environment it lands in, against that Environment's settings; one whose Environments can't be
 * read asks as if nothing were allowed.
 */
export const changeDecision = Effect.fn("Policy.changeDecision")(function* (organizationId: string, who: Who, command: ConfigCommand, facts: Omit<Place, "asks" | "lands"> = {}) {
  const change = storeChange(command);
  if (change === null) return null;
  if (kindOf(who) !== "agent" || facts.approver !== true) return decide(who, change, facts);
  const organization = yield* organizationAsksOf(organizationId);
  if (command.command === "deploy_preview") return decide(who, change, { ...facts, asks: resolveAsks(organization, undefined) });
  const landed = yield* landing(organizationId, command).pipe(Effect.catchTag("StoreRefused", () => Effect.succeed([])));
  const [first, ...rest] = landed.map((environment) => decide(who, change, { ...facts, lands: { environment: environment.id }, asks: resolveAsks(organization, environment.asks) }));
  if (first === undefined) return decide(who, change, facts);
  return rest.reduce((worst, each) => weight(each) > weight(worst) ? each : worst, first);
});
