import "@tanstack/react-start/server-only";
import type { AskOrAllow, ConfigCommand, EnvironmentRef } from "@ployz/sdk";
import { eq, sql } from "drizzle-orm";
import { Effect } from "effect";
import { cloudStore, storeTry } from "#/modules/config-store/store-sdk.server";
import { commandEnvironment } from "#/modules/config-store/store.contract";
import type { Caller } from "#/modules/identity/actor";
import { decide, type Decision, kindOf, type Place, storeChange, type Who } from "#/modules/policy/decide";
import { organizationAsks } from "#/modules/policy/tables";
import { Database } from "#/server/database.server";
import { Forbidden } from "#/server/public-error";

/** The Organization's own setting: whether an agent's Server removal asks a person first. */
export const serverRemovals = Effect.fn("Policy.serverRemovals")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  const [row] = yield* drizzle.select({ serverRemovals: organizationAsks.serverRemovals }).from(organizationAsks)
    .where(eq(organizationAsks.organizationId, organizationId)).limit(1);
  return row?.serverRemovals ?? "ask";
}, Effect.orDie);

/** Sets whether an agent's Server removal asks a person first. Only a person who may change the Organization's settings does. */
export const setServerRemovals = Effect.fn("Policy.setServerRemovals")(function* (caller: Caller, serverRemovals: AskOrAllow) {
  const decision = decide({ ...caller, support: null }, "org:settings");
  if (decision.effect === "deny") return yield* new Forbidden({ message: decision.reason, userFacing: true });
  const { drizzle } = yield* Database;
  yield* drizzle.insert(organizationAsks)
    .values({ organizationId: caller.organization.id, serverRemovals, changedByUserId: caller.userId })
    .onConflictDoUpdate({ target: organizationAsks.organizationId, set: { serverRemovals, changedByUserId: caller.userId, updatedAt: sql`now()` } });
  return { serverRemovals };
});

const NO_REF = { project: null, environment: null };

/**
 * The Environments a Store change lands in, with their settings: a Sync's destination, a Retry's or a Cancel's
 * Deployment's, each of a removed Project's, or the command's own, which the Store fills with the defaults when left out.
 */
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

/** How far a decision holds a change back: a refusal, an ask whatever the change destroys, an ask if it destroys, none. */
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
  const landed = yield* landing(organizationId, command).pipe(Effect.catchTag("StoreRefused", () => Effect.succeed([])));
  const [first, ...rest] = landed.map((environment) => decide(who, change, { ...facts, lands: { environment: environment.id }, asks: environment.asks }));
  if (first === undefined) return decide(who, change, facts);
  return rest.reduce((worst, each) => weight(each) > weight(worst) ? each : worst, first);
});
