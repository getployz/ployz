import { PERMISSIONS, type Permission, reads } from "#/modules/organization/permissions";
import { type Answerer, decide, type Decision, type Lands, type OrganizationRule, type StoreChange, type Who } from "#/modules/policy/decide";

/**
 * The Config Store changes `ployz permissions` answers for. A Cloud operation is left out: whether it asks depends on
 * what its plan changes, and its permission is listed. So are a removal, which turns on whether the Environment is its
 * Project's default or the Project holds a Protected one, and a cancel, which turns on whose Deploy it stops.
 */
const INSPECTED_CHANGES = ["save", "sync", "deploy", "retry", "shut_down"] as const satisfies ReadonlyArray<StoreChange>;
type InspectedChange = (typeof INSPECTED_CHANGES)[number];

export type Inspected = Permission | InspectedChange;
export const ACTIONS: ReadonlyArray<Inspected> = [...PERMISSIONS, ...INSPECTED_CHANGES];

export const isAction = (name: string): name is Inspected => ACTIONS.some((action) => action === name);
const isPermission = (action: Inspected): action is Permission => PERMISSIONS.some((permission) => permission === action);

/** The permission the Store checks for each change, restated from `needs` in ployz-store's command.rs. */
const STORE_NEEDS = {
  save: "changes:stage",
  sync: "changes:stage",
  deploy: "changes:deploy",
  retry: "changes:deploy",
  shut_down: "changes:deploy",
} as const satisfies Record<InspectedChange, Permission>;

/** The changes that also need `changes:destroy` when they destroy something. */
const DESTROYING_NEEDS_DESTROY: ReadonlyArray<InspectedChange> = ["save", "deploy", "retry", "shut_down"];

export type Where = {
  readonly lands: Lands | undefined;
  readonly protected: boolean;
  readonly approver: boolean;
  readonly rules: ReadonlyArray<OrganizationRule>;
};

type Outcome = {
  readonly effect: Decision["effect"];
  readonly answers: Answerer | null;
  readonly reason: string | null;
  readonly rule: Decision["rule"];
};

/** What a change gets when it destroys nothing, and, when that differs, what it gets when it destroys something. */
type Row = Outcome & { readonly action: Inspected; readonly destroying: Outcome | null };

const outcome = (decision: Decision): Outcome => ({
  effect: decision.effect,
  answers: decision.effect === "ask" ? decision.who : null,
  reason: decision.effect === "deny" ? decision.reason : null,
  rule: decision.rule,
});

/** What `who` gets for `action` at `where`, as the gate and the Store decide it, for a write whose effects are not known yet. */
export const effective = (who: Who, action: Inspected, where: Where): Row => {
  if (isPermission(action)) return { action, ...outcome(decide(who, action, { lands: reads(action) ? "reads" : where.lands })), destroying: null };
  const at = (destroys: boolean) => {
    const needs: Permission[] = [STORE_NEEDS[action]];
    if (destroys && DESTROYING_NEEDS_DESTROY.includes(action)) needs.push("changes:destroy");
    const lacking = needs.map((permission) => decide(who, permission, { lands: where.lands ?? "store" })).find((decision) => decision.effect === "deny");
    return outcome(lacking ?? decide(who, action, { lands: where.lands, protected: where.protected, approver: where.approver, destroys, rules: where.rules }));
  };
  const quiet = at(false);
  const destroying = at(true);
  const same = quiet.effect === destroying.effect && quiet.rule.id === destroying.rule.id && quiet.answers === destroying.answers;
  return { action, ...quiet, destroying: same ? null : destroying };
};
