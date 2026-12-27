import "@tanstack/react-start/server-only";
import type { RuleInstall } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { SERVERS_UNANSWERED_MESSAGE } from "#/lib/refusal";
import { parseNamespace } from "#/modules/drafts/drafts.server";
import { readServiceShip } from "#/modules/driver/branch-ship.server";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { landsIn } from "#/modules/policy/decide";
import { OrganizationRuntime } from "#/modules/runtime/organization-runtime.server";
import { Conflict, Unavailable, Validation } from "#/server/public-error";

type Org = { readonly organizationSlug: string };

/** How the last push to a branch left one Service, as Cloud's own drive of it ended. */
export type LastPush = {
  readonly state: "waiting" | "building" | "live" | "unchanged" | "failed" | "unknown";
  readonly commit: string | null;
  readonly reason: string | null;
  readonly at: string | null;
};

/** One Service and a branch that deploys it, as Cloud's connection to the Servers lists it. */
export type PushedService = {
  readonly service: string;
  readonly repositoryId: number;
  readonly repository: string;
  readonly branch: string;
  readonly last: LastPush | null;
};

/**
 * Each Service a branch deploys in the Environment, with how its last push went, for people who haven't connected.
 * Null when Cloud can't reach the Servers. Cloud says only what is on here: "off" is the Servers' to say.
 */
export const pushedServices = Effect.fn("DeployOnPush.list")(function* (actor: Actor, input: Org & { readonly namespace: string }) {
  const namespace = yield* parseNamespace(input.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:read");
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status !== "connected") return null;
  const rules = yield* opened.connected.pushRules().pipe(Effect.catch(() => Effect.succeed(null)));
  if (rules === null) return null;
  const pushed = rules.filter((rule) => rule.namespace === namespace).flatMap(({ source, repository, services }) =>
    services.map((service) => ({ service, repositoryId: source.repository_id, repository, branch: source.branch })));
  return yield* Effect.forEach(pushed, (one) => Effect.map(readServiceShip(organization.id, { namespace, service: one.service }), (ship): PushedService => ({
    ...one,
    last: ship === null || ship.repositoryId !== one.repositoryId || ship.branch !== one.branch ? null
      : { state: ship.state, commit: ship.commit, reason: ship.reason, at: ship.at?.toISOString() ?? null },
  })));
}, Effect.scoped);

/** A signed rule that ends one: Cloud relays nothing that would turn one on through here. */
const SignedEnd = Schema.Struct({
  rule: Schema.Struct({ body: Schema.fromJsonString(Schema.Struct({ namespace: Schema.String, ended: Schema.Literal(true) })) }),
});

/**
 * Hand every Server the end of a rule this person's passkey signed, and answer why each that didn't take it didn't. The
 * browser then asks the Servers itself whether it is off: this answer only explains one that still deploys.
 */
export const turnOffDeployOnPush = Effect.fn("DeployOnPush.turnOff")(function* (actor: Actor, input: Org & { readonly install: string }) {
  const unreadable = () => new Validation({ message: "That approval doesn't turn off deploy on push.", userFacing: true });
  const install = yield* Schema.decodeUnknownEffect(Schema.fromJsonString(Schema.Unknown))(input.install).pipe(Effect.mapError(unreadable));
  const { rule } = yield* Schema.decodeUnknownEffect(SignedEnd)(install).pipe(Effect.mapError(unreadable));
  const namespace = yield* parseNamespace(rule.body.namespace);
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "changes:deploy", landsIn(namespace));
  const opened = yield* (yield* OrganizationRuntime).open(organization.id);
  if (opened.status === "no_connection") return yield* new Conflict({ message: "This Organization has no servers yet.", userFacing: true });
  if (opened.status === "unreachable") return yield* new Unavailable({ message: SERVERS_UNANSWERED_MESSAGE, userFacing: true });
  // SAFETY: each Server parses the whole rule and checks its passkey answer; Cloud only carries it.
  const { rules } = yield* opened.connected.drive({ kind: "rules", rules: [install as RuleInstall] }).pipe(
    Effect.mapError((cause) => new Unavailable({ message: SERVERS_UNANSWERED_MESSAGE, cause, userFacing: true })),
  );
  yield* Effect.logInfo("Deploy on push turned off", { organizationId: organization.id, userId: actor.userId, namespace, rules });
  return rules.flatMap(({ missed }) => missed.map(({ machine, message }) => ({ machine, message })));
}, Effect.scoped);
