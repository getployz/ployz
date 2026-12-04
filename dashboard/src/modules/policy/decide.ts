import type { ConfigCommand } from "@ployz/sdk";
import { type Caller, type Credential, OUTSIDE_ENVIRONMENT } from "#/modules/identity/actor";
import { OPERATIONS } from "#/modules/operations/operations";
import { can, PERMISSIONS, type Permission, type PermissionRole, refusalFor, reads } from "#/modules/organization/permissions";

/**
 * Who acts: a member by role, or Ployz support while the Organization allows it, through a credential, from a surface.
 * Someone who is neither reaches no Organization, so the gate answers them before anything here.
 */
export type Who = Pick<Caller, "role" | "support"> & {
  readonly credential?: Credential | undefined;
  /** Absent for a caller that only uses permissions, which ask no one. */
  readonly via?: Caller["via"] | undefined;
};

/** The Config Store writes that may ask someone first, as people call them. */
export const STORE_CHANGES = ["deploy", "retry", "save", "sync", "remove", "cancel", "shut_down"] as const;
export type StoreChange = (typeof STORE_CHANGES)[number];

/** The Cloud operations, and unprotecting an Environment, which asks as they do. */
export type Operation = keyof typeof OPERATIONS | "environment.unprotect";

/** A change asks whether someone must say yes first. Its permission is checked where it lands: the gate, or the Store. */
export type Change = StoreChange | Operation;

export type Action = Permission | Change;

/**
 * Where a use of a permission lands, which a token's Environment must cover: `reads` touch none; `store` writes are
 * held to it by the Store; an `environment` write needs that Environment, by ID; an `organization` write lands in
 * none, so a token limited to an Environment may not make it.
 */
export type Lands = "reads" | "store" | "organization" | { readonly environment: string };

/** Who a caller is, by its credential: you, signed in (`full`), an agent acting for you, or a token a pipeline holds (`ci`). */
export type Kind = "full" | "agent" | "ci";
export const KINDS: ReadonlyArray<Kind> = ["full", "agent", "ci"];

/** `who`'s kind: an agent is anyone whose call came through an agent, a token without one is CI, and a session is you. */
export const kindOf = (who: Pick<Who, "credential" | "via">): Kind =>
  who.via === "agent" ? "agent" : who.credential?.kind === "token" ? "ci" : "full";

/**
 * Every kind `who` answers to for a deny or an ask: its kind, and what its credential was made as, which a request's
 * agent marker can add to but never take away. A token made for CI stays CI when it says it came through an agent.
 */
const kindsOf = (who: Pick<Who, "credential" | "via">): ReadonlyArray<Kind> =>
  who.credential?.kind === "token" ? [kindOf(who), who.credential.made === "agent" ? "agent" : "ci"] : [kindOf(who)];

/** The changes an Organization rule may name: the Config Store's, which every surface weighs in the Environment they land in. */
export const RULE_ACTIONS = STORE_CHANGES;
export type RuleAction = StoreChange;

/** The changes an Organization rule may ask about: those Ployz can hold for a person, bound to what they'd change. */
export const ASKABLE: ReadonlyArray<RuleAction> = ["deploy"];

/**
 * A rule an owner or admin set for the Organization: `effect` for `action`, in one Environment (by ID) or all of them, for
 * one kind of caller or all of them.
 */
export type OrganizationRule = {
  readonly id: string;
  readonly effect: "allow" | "ask" | "deny";
  readonly action: RuleAction;
  readonly environment: string | null;
  readonly kind: Kind | null;
  /** The one token it binds, by ID, or null for every caller its kind names. */
  readonly token: string | null;
  /** Whoever set it can protect Environments now, so its allow answers a Protected Environment's ask ahead of time. */
  readonly protector: boolean;
};

/** What decide reads about where an action lands. Every fact absent reads as no. */
export type Place = {
  /** Defaults to `reads` for a read permission and to `organization` for anything else. */
  readonly lands?: Lands | undefined;
  /** The Environment it lands in is Protected. */
  readonly protected?: boolean | undefined;
  /** A person could answer an ask in this Organization: an Agent sandbox nobody claimed has only agents. */
  readonly approver?: boolean | undefined;
  /**
   * It destroys or interrupts something there, or asks an agent's person though it doesn't (a Cluster rename, a
   * restore). Undefined when Cloud doesn't know, because the Store reviews the write: then an ask that holds only when
   * it destroys something is passed on for the Store to decide.
   */
  readonly destroys?: boolean | undefined;
  /**
   * An operation a Protected Environment leaves to someone who can protect it: one that interrupts or takes off what
   * runs there, and a cancel that stops another member's Deploy that ships. Every other Store write that ships is
   * guarded without it.
   */
  readonly guarded?: boolean | undefined;
  /** The Organization's own rules, which a change weighs after the built-in ones. Absent where no change is decided. */
  readonly rules?: ReadonlyArray<OrganizationRule> | undefined;
};

/**
 * Who may answer an ask: any member who answers approvals, only someone who can protect the Environment, or `you`, the
 * caller at their own `ployz`, with y at the terminal or `--yes`.
 */
export type Answerer = "person" | "protector" | "you";

/** The operations a person's own `ployz` never asks them about, even when they interrupt something. */
const NEVER_ASKS_YOU: ReadonlyArray<Action> = [
  "server.drain", "server.upgrade", "volume.move", "volume.resize", "volume.mirror", "volume.sync", "volume.seed",
  "service.start", "service.stop", "service.restart", "service.move",
];

/** The operations that ask a person's own `ployz` first when they destroy something: every other one. */
const asksYou = (action: Action) => isOperation(action) && !NEVER_ASKS_YOU.includes(action);

/** What `ployz permissions` shows of a rule, beside its effect. Built-in rules restate how Ployz behaved before rules. */
export type Rule = {
  readonly id: string;
  readonly effect: "allow" | "ask" | "deny";
  readonly action: string;
  readonly who: string;
  readonly place: string | null;
  readonly source: "built-in" | "organization";
};

export type Decision =
  | { readonly effect: "allow"; readonly rule: Rule }
  /** `destroys`: it asks only if the write destroys something, which the Store decides. */
  | { readonly effect: "ask"; readonly who: Answerer; readonly destroys?: true; readonly rule: Rule }
  | { readonly effect: "deny"; readonly reason: string; readonly rule: Rule };

/** What a change refused in a Protected Environment answers someone who can't protect it. */
export const OWNER_OR_ADMIN = "An owner or admin does this.";

type Facts = { readonly who: Who; readonly action: Action; readonly place: Place };

type Built = Rule & {
  readonly covers: (action: Action) => boolean;
  readonly holds: (facts: Facts) => boolean;
  readonly answers?: Answerer;
  /** For an ask, whether it holds only when it destroys something. */
  readonly destroying?: true;
  readonly reason?: (facts: Facts) => string;
};

const isPermission = (action: Action): action is Permission => PERMISSIONS.some((permission) => permission === action);
const isStore = (action: Action): action is StoreChange => STORE_CHANGES.some((change) => change === action);
const isOperation = (action: Action): action is Operation => !isPermission(action) && !isStore(action);

const roleOf = (who: Who): PermissionRole | null => who.role ?? (who.support === null ? null : "support");

const grantOf = (who: Who) => who.credential?.kind === "token" ? who.credential.grant : null;

/** Why a token limited to Environment `environment` (an ID) may not make a use that `lands` there, or null when it may. */
export const beyondEnvironment = (environment: string | null | undefined, lands: Lands) => {
  if (environment === null || environment === undefined || lands === "reads" || lands === "store") return null;
  return lands !== "organization" && lands.environment === environment ? null : OUTSIDE_ENVIRONMENT;
};

/** Where a use in Environment `environment` (an ID) lands: the Organization when it names none. */
export const landsIn = (environment: string | null | undefined): Lands =>
  environment === undefined || environment === null ? "organization" : { environment };

/** Whether `lands` names one Environment. */
export const inEnvironment = (lands: Lands | undefined): lands is { readonly environment: string } =>
  lands !== undefined && lands !== "reads" && lands !== "store" && lands !== "organization";

const landsOf = (action: Permission, place: Place): Lands => place.lands ?? (reads(action) ? "reads" : "organization");

const agent = ({ who }: Facts) => who.via === "agent";
const approver = ({ place }: Facts) => place.approver === true;

/** Whether `who`'s role can protect Environments, whatever its token's grant leaves out. */
const rolesProtect = (who: Who) => who.role !== null && can(who.role, "environments:protect");

/** Whether the permissions `who` holds, its token's grant included, leave out protecting Environments, wherever its Environment. */
const holdsNoProtect = (who: Who) => {
  const role = roleOf(who);
  const grant = grantOf(who);
  return role === null || !can(role, "environments:protect") || (grant !== null && grant.permissions !== null && !grant.permissions.includes("environments:protect"));
};

/** Cloud's guard: the Environment is Protected and `who` may not protect it there, its token's Environment included. */
const cloudGuards = (facts: Facts) =>
  facts.place.protected === true && decide(facts.who, "environments:protect", { lands: facts.place.lands }).effect !== "allow";

/**
 * The Store's guard, which it applies itself: a Protected Environment asks whoever holds no `environments:protect`,
 * except an owner's or admin's token, unless an agent deploys or retries with it. A protector's token's retry asks
 * when it destroys something.
 */
const storeGuards = (facts: Facts) => {
  const { who, action, place } = facts;
  if (place.protected !== true || !holdsNoProtect(who) || (action === "cancel" && place.guarded !== true)) return false;
  const protector = rolesProtect(who);
  if (!protector || (agent(facts) && (action === "deploy" || action === "retry"))) return true;
  return action === "retry" && place.destroys !== false;
};

/** The guard that holds for `action`: Cloud's for a Deploy from a member it can link, the Store's for any other write. */
const guards = (facts: Facts) => {
  if (isOperation(facts.action)) return facts.place.guarded === true && cloudGuards(facts);
  if (facts.action === "deploy" && facts.who.role !== null && approver(facts)) return cloudGuards(facts);
  return storeGuards(facts);
};

/** The changes a Protected Environment refuses or asks about alike; a stop, restart or removal has a rule of its own. */
const guardedChange = (action: Action) =>
  !isPermission(action) && action !== "service.stop" && action !== "service.restart" && action !== "remove";

/** Who holds `permission` by role, as a rule shows it. */
const holdersOf = (permission: Permission) => {
  const holders = can("member", permission) ? "every member" : can("admin", permission) ? "owners and admins" : "owners";
  return can("support", permission) ? `${holders}, and support` : holders;
};

/** `permission`'s least role, restated from `LEAST_ROLE`: every member role from it up, and support for what an admin holds. */
const roleRule = (permission: Permission): Built => ({
  id: `role:${permission}`,
  effect: "allow",
  action: permission,
  who: holdersOf(permission),
  place: null,
  source: "built-in",
  covers: (action) => action === permission,
  holds: ({ who }) => {
    const role = roleOf(who);
    return role !== null && can(role, permission);
  },
});

const CHANGE_DEFAULT: Built = {
  id: "change:default",
  effect: "allow",
  action: "any change no rule asks about",
  who: "anyone who holds its permission",
  place: null,
  source: "built-in",
  covers: (action) => !isPermission(action),
  holds: () => true,
};

/**
 * Every rule that ships with Ployz, in the order a refusal is worded: when several denials hold, the first one's reason
 * shows. Effects never reorder: deny beats ask, ask beats allow.
 */
export const BUILT_IN: ReadonlyArray<Built> = [
  ...PERMISSIONS.map(roleRule),
  {
    id: "token:grant",
    effect: "deny",
    action: "any permission its grant leaves out",
    who: "a token",
    place: null,
    source: "built-in",
    covers: isPermission,
    holds: ({ who, action }) => {
      const grant = grantOf(who);
      return grant !== null && grant.permissions !== null && !grant.permissions.some((permission) => permission === action);
    },
    reason: ({ action }) => `This token's grant doesn't include ${action}.`,
  },
  {
    id: "token:environment",
    effect: "deny",
    action: "any write",
    who: "a token made for one Environment",
    place: "outside that Environment",
    source: "built-in",
    covers: isPermission,
    holds: ({ who, action, place }) => isPermission(action) && beyondEnvironment(grantOf(who)?.environment, landsOf(action, place)) !== null,
    reason: () => OUTSIDE_ENVIRONMENT,
  },
  {
    id: "unprotect:permission",
    effect: "deny",
    action: "environment.unprotect",
    who: "anyone who can't protect it",
    place: null,
    source: "built-in",
    covers: (action) => action === "environment.unprotect",
    holds: ({ who, place }) => decide(who, "environments:protect", { lands: place.lands }).effect !== "allow",
    reason: ({ who, place }) => denied(decide(who, "environments:protect", { lands: place.lands })) ?? "",
  },
  {
    id: "protected:remove",
    effect: "deny",
    action: "remove",
    who: "anyone: unprotect it first. A Project that holds one: anyone whose permissions leave out environments:protect",
    place: "a Protected Environment, or a Project that holds one",
    source: "built-in",
    covers: (action) => action === "remove",
    holds: ({ who, place }) => place.protected === true && (inEnvironment(place.lands) || holdsNoProtect(who)),
    reason: ({ place }) => inEnvironment(place.lands) ? "This Environment is Protected: unprotect it first." : refusalFor("environments:protect"),
  },
  {
    id: "protected:deny",
    effect: "deny",
    action: "save, sync, retry, cancel of another's Deploy, shut_down, and operations that interrupt what runs",
    who: "anyone who can't protect it, unless an agent asks and a person could answer",
    place: "a Protected Environment",
    source: "built-in",
    covers: guardedChange,
    holds: (facts) => guards(facts) && !(agent(facts) && approver(facts))
      && !(facts.action === "deploy" && facts.who.role !== null && approver(facts)),
    reason: () => OWNER_OR_ADMIN,
  },
  {
    id: "protected:deploy",
    effect: "ask",
    answers: "protector",
    action: "deploy",
    who: "anyone who can't protect it, unless an owner or admin allowed their token or agent",
    place: "a Protected Environment",
    source: "built-in",
    covers: (action) => action === "deploy",
    holds: (facts) => facts.who.role !== null && approver(facts) && cloudGuards(facts),
  },
  {
    id: "protected:service",
    effect: "ask",
    answers: "protector",
    action: "service.stop, service.restart",
    who: "anyone who can't protect it",
    place: "a Protected Environment",
    source: "built-in",
    covers: (action) => action === "service.stop" || action === "service.restart",
    holds: cloudGuards,
  },
  {
    id: "protected:agent",
    effect: "ask",
    answers: "protector",
    action: "save, sync, retry, cancel of another's Deploy, shut_down, and operations that interrupt what runs",
    who: "an agent that can't protect it",
    place: "a Protected Environment",
    source: "built-in",
    covers: guardedChange,
    holds: (facts) => agent(facts) && approver(facts) && guards(facts),
  },
  {
    id: "ci:destroys",
    effect: "deny",
    action: "Store writes, and operations that ployz asks a person about, that destroy something",
    who: "a token",
    place: null,
    source: "built-in",
    covers: (action) => isStore(action) || asksYou(action),
    holds: ({ who, place }) => kindsOf(who).includes("ci") && place.destroys === true,
    reason: () => "This destroys something, so a person says yes to it first. Run it from your own ployz login, or in Ployz Cloud.",
  },
  {
    id: "you:operation",
    effect: "ask",
    answers: "you",
    action: "operations that destroy something, except a drain, an upgrade, a Volume move or resize, and a Service's start, stop or restart",
    who: "you, from ployz",
    place: null,
    source: "built-in",
    covers: asksYou,
    holds: ({ who, place }) => who.via === "cli" && kindOf(who) === "full" && place.destroys === true,
  },
  {
    id: "agent:deploy",
    effect: "ask",
    answers: "person",
    action: "deploy, retry",
    who: "an agent",
    place: null,
    source: "built-in",
    covers: (action) => action === "deploy" || action === "retry",
    holds: (facts) => agent(facts) && approver(facts),
  },
  {
    id: "agent:store",
    effect: "ask",
    answers: "person",
    destroying: true,
    action: "save, remove, shut_down that destroy something",
    who: "an agent",
    place: null,
    source: "built-in",
    covers: (action) => action === "save" || action === "remove" || action === "shut_down",
    holds: (facts) => agent(facts) && approver(facts) && facts.place.destroys !== false,
  },
  {
    id: "agent:operation",
    effect: "ask",
    answers: "person",
    action: "operations that destroy or interrupt something",
    who: "an agent",
    place: null,
    source: "built-in",
    covers: isOperation,
    holds: (facts) => agent(facts) && approver(facts) && facts.place.destroys === true,
  },
  CHANGE_DEFAULT,
];

const shown = ({ id, effect, action, who, place, source }: Built): Rule => ({ id, effect, action, who, place, source });

const organizationShown = ({ id, effect, action, environment, kind, token }: OrganizationRule): Rule =>
  ({ id, effect, action, who: token === null ? kind ?? "anyone" : `token ${token}`, place: environment, source: "organization" });

/** The Organization rules that name `action` where it lands, for any kind `who` answers to: an allow only for its own kind. */
const organizationRules = (who: Who, action: Action, place: Place) => {
  const kind = kindOf(who);
  const kinds = kindsOf(who);
  const environment = inEnvironment(place.lands) ? place.lands.environment : null;
  return (place.rules ?? []).filter((rule) => rule.action === action
    && (rule.kind === null || (rule.effect === "allow" ? rule.kind === kind && kinds.every((each) => each === kind) : kinds.includes(rule.kind)))
    && (rule.token === null || (who.credential?.kind === "token" && who.credential.id === rule.token && kind !== "agent"))
    && (rule.environment === null || rule.environment === environment));
};

/**
 * Whether `who` may take `action` at `place`: allow, ask someone first, or deny with the reason a refusal shows. Every
 * rule that covers the action and holds is weighed; deny beats ask and ask beats allow, whatever their order. A
 * permission nothing allows is denied, worded for the least role that holds it.
 */
export const decide = (who: Who, action: Action, place: Place = {}): Decision => {
  const facts: Facts = { who, action, place };
  const holding = BUILT_IN.filter((rule) => rule.covers(action) && rule.holds(facts));
  const allowed = holding.find((rule) => rule.effect === "allow");
  if (allowed === undefined && isPermission(action)) return { effect: "deny", reason: refusalFor(action), rule: shown(roleRule(action)) };
  // An Organization deny is shown before a built-in one, so every surface that enforces only the Organization's sees it.
  const ruled = organizationRules(who, action, place);
  const refused = ruled.find((rule) => rule.effect === "deny");
  if (refused !== undefined) return { effect: "deny", reason: `An Organization rule refuses ${action} here.`, rule: organizationShown(refused) };
  const denied = holding.find((rule) => rule.effect === "deny");
  if (denied !== undefined) return { effect: "deny", reason: denied.reason?.(facts) ?? OWNER_OR_ADMIN, rule: shown(denied) };
  // In the dashboard the person's own click answers an Organization ask; an agent and a token wait for a person.
  const ruledAsk = who.via === "dashboard" ? undefined : ruled.find((rule) => rule.effect === "ask");
  // In a Protected Environment only an owner's or admin's allow answers ahead, and only for a caller whose role could
  // protect it, held back by its token or by being an agent: a member's own ask stays theirs.
  const ruledAllow = ruled.find((rule) => rule.effect === "allow" && (place.protected !== true || (rule.protector && rolesProtect(who))));
  const asked = holding.find((rule) => rule.effect === "ask" && (ruledAllow === undefined || ruledAsk !== undefined));
  if (asked === undefined && ruledAsk !== undefined) return { effect: "ask", who: "person", rule: organizationShown(ruledAsk) };
  if (asked !== undefined) {
    const answerer = asked.answers === "person" && place.protected === true ? "protector" : asked.answers ?? "person";
    const destroys = asked.destroying === true && place.destroys === undefined;
    // The built-in ask names who answers; an Organization ask that also holds is the rule shown, so it stays bound.
    const rule = ruledAsk === undefined ? shown(asked) : organizationShown(ruledAsk);
    return destroys ? { effect: "ask", who: answerer, destroys, rule } : { effect: "ask", who: answerer, rule };
  }
  if (ruledAllow !== undefined) return { effect: "allow", rule: organizationShown(ruledAllow) };
  return { effect: "allow", rule: shown(allowed ?? CHANGE_DEFAULT) };
};

/** What a denial says, or null when the decision allows or asks. */
export const denied = (decision: Decision) => decision.effect === "deny" ? decision.reason : null;

/** The change a Config Store command is, or null for a write that never asks anyone. */
export const storeChange = (command: ConfigCommand): StoreChange | null => {
  switch (command.command) {
    case "publish":
      return "save";
    case "sync":
    case "remove":
    case "cancel":
      return command.command;
    case "admit":
      if (command.admit === "latest") return "deploy";
      return command.admit === "deploy" || command.admit === "retry" || command.admit === "shut_down" ? command.admit : null;
    default:
      return null;
  }
};
