import { Schema } from "effect";
import { type MemberRole, PERMISSIONS, PERSON_ONLY, type Permission, permissionsOf, reads, type SupportShows } from "#/modules/organization/permissions";

/** What a token may do: the permissions it keeps of its maker's, all when null, and the one Environment it may write, by its Namespace. */
export type TokenGrant = {
  readonly permissions: ReadonlyArray<Permission> | null;
  readonly environment: string | null;
};

/** An agent login's token: everything its maker holds, which the policy narrows by its kind. */
export const FULL_GRANT: TokenGrant = { permissions: null, environment: null };

const READ_PERMISSIONS = PERMISSIONS.filter(reads);
/** A read-only Organization Token, as one made before CI keys still is. */
export const READ_GRANT: TokenGrant = { permissions: READ_PERMISSIONS, environment: null };
const DEPLOY_PERMISSIONS = PERMISSIONS.filter((permission) => reads(permission) || permission === "changes:stage" || permission === "changes:deploy");

/** A CI key's token: it reads, stages and deploys, in its one Environment when the key names one. */
export const ciGrant = (environment: string | null): TokenGrant => ({ permissions: DEPLOY_PERMISSIONS, environment });

const same = (left: ReadonlyArray<string>, right: ReadonlyArray<string>) =>
  left.length === right.length && left.every((value) => right.includes(value));

/**
 * `as` names who a full token acts as: "you" for the viewer's own, its owner for a teammate's. `place` is a Deploy
 * token's Environment as PROJECT/ENV, absent once that Environment is gone.
 */
export const grantLabel = (grant: TokenGrant, as = "you", place?: string): string => {
  if (grant.permissions === null) return `Full as ${as}`;
  if (same(grant.permissions, READ_PERMISSIONS)) return "Read only";
  if (same(grant.permissions, DEPLOY_PERMISSIONS)) return place === undefined ? "Deploy" : `Deploy ${place}`;
  return "Custom";
};

/** A token's refusal to write outside its Environment, worded as the Store words it. */
export const OUTSIDE_ENVIRONMENT = "This token can deploy only to the Environment it was made for.";

const granted = (held: ReadonlyArray<Permission>, grant: TokenGrant): Permission[] =>
  grant.permissions === null ? [...held] : held.filter((permission) => grant.permissions?.includes(permission));

export const Actor = Schema.Struct({
  userId: Schema.String,
});

/** A user, and the credential they act through: the Organization gate narrows a token's Access to its grant. */
export type Actor = typeof Actor.Type & { readonly credential?: Credential };

/** A dashboard request's Actor: the browser session it came through is what opening an Organization moves. */
export type SessionActor = Actor & { readonly credential: { readonly kind: "session"; readonly id: string } };

/** A session (the dashboard or `ployz login`), an Organization Token, or a remote agent's OAuth grant. */
export type CredentialKind = "session" | "token" | "oauth";

export const TOKEN_KINDS = ["cli", "agent"] as const;
export type TokenKind = (typeof TOKEN_KINDS)[number];

export type Credential =
  | { readonly kind: "session"; readonly id: string }
  /** `client` is the name the agent's client registered under, which the client chose and nothing checked. */
  | { readonly kind: "oauth"; readonly id: string; readonly client: string | null }
  /** `made` is the kind the token was made as, which no request header changes. */
  | { readonly kind: "token"; readonly id: string; readonly grant: TokenGrant; readonly made: TokenKind };

/**
 * Who a request acts as, bound to one Organization. A `ployz` API request is a member, through a signed-in session (a
 * device's active Organization) or an Organization Token; a dashboard request is a member or support, through the
 * session, in the Organization its URL names; a remote agent is a member through an OAuth grant bound to one
 * Organization. It is an Actor, so Actor-taking operations accept it. `role` is a member's
 * role there, null for support; `support` is what Ployz support may read there, null for a member.
 */
export type Caller = Actor & {
  readonly organization: { readonly id: string; readonly slug: string };
  readonly credential: Credential;
  readonly role: MemberRole | null;
  readonly support: SupportShows | null;
  readonly via: "dashboard" | "cli" | "agent";
  readonly agent?: { readonly name: string; readonly mcp: boolean };
};

/** A Caller acting through an agent: the sidebar, or a remote MCP client. */
export type AgentCaller = Omit<Caller, "via"> & { readonly via: "agent" };

type Holder = Pick<Caller, "role" | "support"> & Partial<Pick<Caller, "credential" | "via">>;

export const throughAgent = (caller: Partial<Pick<Caller, "credential" | "via">>) =>
  caller.credential?.kind === "token" ? caller.credential.made === "agent" : caller.via === "agent";

export const personSignedIn = (caller: Pick<Caller, "credential" | "via">) =>
  caller.credential.kind === "session" && !throughAgent(caller);

const heldBy = (caller: Holder): Permission[] => {
  const role = caller.role !== null ? permissionsOf(caller.role) : caller.support !== null ? permissionsOf("support") : [];
  const held = throughAgent(caller) || caller.credential?.kind === "token" ? role.filter((permission) => !PERSON_ONLY.includes(permission)) : role;
  return caller.credential?.kind === "token" ? granted(held, caller.credential.grant) : held;
};

export const callerPermissions = (caller: Holder): Permission[] => heldBy(caller);

/** The one Environment a token may write, by its Namespace; undefined for a caller held to none. */
export const callerEnvironment = (caller: Pick<Caller, "credential">): string | undefined =>
  caller.credential.kind === "token" && caller.credential.grant.environment !== null ? caller.credential.grant.environment : undefined;

/** What a proposal row keeps of the one Environment `caller`'s token may write, by its Namespace; null for a caller held to none. */
export const heldTo = (caller: Pick<Caller, "credential">): string[] | null => {
  const environment = callerEnvironment(caller);
  return environment === undefined ? null : [environment];
};
