import type { AskOrAllow, ConfigCommand, DestructiveEffect, DestructiveKind } from "@ployz/sdk";
import { type Caller, type Credential, OUTSIDE_ENVIRONMENT, throughAgent } from "#/modules/identity/actor";
import { OPERATIONS } from "#/modules/operations/operations";
import { can, PERMISSIONS, PERSON_ONLY, type Permission, type PermissionRole, refusalFor, reads } from "#/modules/organization/permissions";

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

/** The Cloud operations, and the member changes published commands make. */
export type Operation = keyof typeof OPERATIONS | "member.role" | "member.remove" | "invite.revoke" | "organization.remove";

/** A change may ask someone first. Its permission is checked where it lands: the gate, or the Store. */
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

/** `who`'s kind: anyone whose call came through an agent is one, a token made for CI is CI, and anyone else is you. */
export const kindOf = (who: Pick<Who, "credential" | "via">): Kind =>
  throughAgent(who) ? "agent" : who.credential?.kind === "token" ? "ci" : "full";

/**
 * What asks a person first before an agent's change, each `ask` or `allow`: an Environment's Agent deploys and
 * Destructive deploys, and the Organization's Server removals. One left out asks.
 */
export type Asks = {
  readonly agent_deploys?: AskOrAllow | undefined;
  readonly destructive_deploys?: AskOrAllow | undefined;
  readonly server_removals?: AskOrAllow | undefined;
};
export type Setting = keyof Asks;

/** What decide reads about where an action lands. Every fact absent reads as no. */
export type Place = {
  /** Defaults to `reads` for a read permission and to `organization` for anything else. */
  readonly lands?: Lands | undefined;
  /** A person could answer an ask in this Organization: an Agent sandbox nobody claimed has only agents. */
  readonly approver?: boolean | undefined;
  /**
   * It destroys something, as `destroys` decides from its plan. Undefined when Cloud doesn't know yet, because the
   * Store reviews the write: then an ask that holds only when it destroys something holds once the Store's plan does.
   */
  readonly destroys?: boolean | undefined;
  /** It destroys or interrupts something its caller confirms first: a removal, a restore, the last web door, a rename. */
  readonly confirms?: boolean | undefined;
  /** The settings where it lands. */
  readonly asks?: Asks | undefined;
  /** It deploys something its caller holds no key or signed rule for, so a person's passkey signs it. */
  readonly unsigned?: boolean | undefined;
};

/** Who may answer an ask: any member who answers approvals, or `you`, the caller, with a yes to exactly what it destroys. */
export type Answerer = "person" | "you";

/** What `ployz permissions` shows of a rule, beside its effect. A `setting` is one a person chose for an Environment or the Organization. */
export type Rule = {
  readonly id: string;
  readonly effect: "allow" | "ask" | "deny";
  readonly action: string;
  readonly who: string;
  readonly place: string | null;
  readonly source: "built-in" | "setting";
};

export type Decision =
  | { readonly effect: "allow"; readonly rule: Rule }
  /** `destroys`: it asks only if the write destroys something, which its plan decides. */
  | { readonly effect: "ask"; readonly who: Answerer; readonly destroys?: true; readonly rule: Rule }
  | { readonly effect: "deny"; readonly reason: string; readonly rule: Rule };

/** What an agent hears when it asks for something only a person does. */
export const PERSON_ONLY_REFUSAL = "Only a person does this, signed in as themselves.";

/**
 * What each Destructive Effect's kind does to what runs: destroy it for good, or interrupt or change it. A detach that
 * moves a Service onto a restored Volume destroys too, as `lost_after` says.
 */
const DESTROYS = {
  removes_service: true,
  deletes_volume: true,
  restores_volume: true,
  removes_server: true,
  removes_organization: true,
  detaches_volume: false,
  removes_domain: false,
  removes_member: false,
  changes_role: false,
  revokes_invite: false,
  stops_service: false,
  restarts_service: false,
} as const satisfies Record<DestructiveKind, boolean>;

/**
 * Whether a plan destroys something: removes a Service, a Volume or a Server, restores a Volume, or loses writes no
 * effect names. A stop, a restart, a domain or a detach without a restore only interrupts.
 */
export const destroys = (plan: { readonly effects: ReadonlyArray<DestructiveEffect>; readonly loses?: string | undefined }) =>
  plan.loses !== undefined || plan.effects.some((effect) => DESTROYS[effect.kind] || effect.lost_after !== undefined);

/** The operations that take Servers or what only they hold out of the Organization, which its Server removals setting decides. */
const SERVER_REMOVALS: ReadonlyArray<Action> = ["server.remove", "server.forget", "servers.forget_all", "namespace.clean"];

/** The operations a caller's own confirm never stops, even when they interrupt something. */
const NEVER_CONFIRMED: ReadonlyArray<Action> = [
  "server.drain", "server.upgrade", "volume.move", "volume.resize", "volume.mirror", "volume.sync", "volume.seed",
  "service.start", "service.stop", "service.restart", "service.move",
];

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

/** An operation on a Service or a Volume, which lands in its Environment. */
export const inEnvironmentOperation = (action: Action) => isOperation(action) && (action.startsWith("service.") || action.startsWith("volume."));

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
 * A setting that asks a person before an agent's change: its built-in ask while the setting reads ask, and the
 * setting's own allow once a person allowed it. Where no person could answer, an agent asks no one.
 */
const setting = (spec: {
  readonly id: string;
  readonly setting: Setting;
  readonly action: string;
  readonly place: string;
  readonly covers: (action: Action) => boolean;
  readonly applies: (facts: Facts) => boolean;
  readonly destroying?: true;
}): ReadonlyArray<Built> => {
  const { setting: key, applies, destroying, ...shown } = spec;
  const asked = (facts: Facts) => kindOf(facts.who) === "agent" && facts.place.approver === true && applies(facts);
  const allows = (facts: Facts) => facts.place.asks?.[key] === "allow";
  return [
    { ...shown, effect: "ask", who: "an agent", source: "built-in", answers: "person", ...(destroying && { destroying }), holds: (facts) => asked(facts) && !allows(facts) },
    { ...shown, effect: "allow", who: "an agent", source: "setting", holds: (facts) => asked(facts) && allows(facts) },
  ];
};

const deploys = (action: Action) => action === "deploy" || action === "retry";

/** The Store changes that may destroy what runs, as the Store's plan of each says. */
const DESTROYING_CHANGES: ReadonlyArray<Action> = ["deploy", "retry", "save", "shut_down", "remove"];

/**
 * Every rule that ships with Ployz, in the order a refusal or an ask is worded: when several hold, the first one's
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
    id: "person:only",
    effect: "deny",
    action: PERSON_ONLY.join(", "),
    who: "an agent or a key",
    place: null,
    source: "built-in",
    covers: (action) => PERSON_ONLY.some((permission) => permission === action),
    holds: ({ who }) => kindOf(who) !== "full",
    reason: () => PERSON_ONLY_REFUSAL,
  },
  {
    id: "unsigned:deploy",
    effect: "ask",
    answers: "person",
    action: "deploy",
    who: "anyone without a key that signs it",
    place: null,
    source: "built-in",
    covers: (action) => action === "deploy",
    holds: ({ place }) => place.unsigned === true,
  },
  ...setting({
    id: "agent:deploys",
    setting: "agent_deploys",
    action: "deploy, retry",
    place: "an Environment's Agent deploys",
    covers: deploys,
    applies: () => true,
  }),
  ...setting({
    id: "agent:destroys",
    setting: "destructive_deploys",
    action: "Store changes and Environment operations that destroy something",
    place: "an Environment's Destructive deploys",
    covers: (action) => DESTROYING_CHANGES.includes(action) || inEnvironmentOperation(action),
    applies: ({ action, place }) => isStore(action) ? place.destroys !== false : place.destroys === true,
    destroying: true,
  }),
  ...setting({
    id: "agent:server_removals",
    setting: "server_removals",
    action: SERVER_REMOVALS.join(", "),
    place: "the Organization's Server removals",
    covers: (action) => SERVER_REMOVALS.includes(action),
    applies: ({ place }) => place.destroys === true,
  }),
  {
    id: "you:destroys",
    effect: "ask",
    answers: "you",
    action: "operations that destroy something, except a drain, an upgrade, a Volume move or resize, and a Service's start, stop, restart or move",
    who: "anyone outside the dashboard, whose dialog confirms it",
    place: null,
    source: "built-in",
    covers: (action) => isOperation(action) && !NEVER_CONFIRMED.includes(action),
    holds: ({ who, place }) => who.via !== undefined && who.via !== "dashboard" && place.confirms === true,
  },
  CHANGE_DEFAULT,
];

const shown = ({ id, effect, action, who, place, source }: Built): Rule => ({ id, effect, action, who, place, source });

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
  const refused = holding.find((rule) => rule.effect === "deny");
  if (refused !== undefined) return { effect: "deny", reason: refused.reason?.(facts) ?? "", rule: shown(refused) };
  const asked = holding.find((rule) => rule.effect === "ask");
  if (asked !== undefined) {
    const rule = shown(asked);
    const answerer = asked.answers ?? "person";
    return asked.destroying === true && place.destroys === undefined
      ? { effect: "ask", who: answerer, destroys: true, rule }
      : { effect: "ask", who: answerer, rule };
  }
  const chosen = holding.find((rule) => rule.effect === "allow" && rule.source === "setting");
  return { effect: "allow", rule: shown(chosen ?? allowed ?? CHANGE_DEFAULT) };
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
