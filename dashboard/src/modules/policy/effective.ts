import { OPERATIONS } from "#/modules/operations/operations";
import { PERMISSIONS, type Permission, reads } from "#/modules/organization/permissions";
import { type Action, type Change, decide, type Decision, type Lands, type Operation, STORE_CHANGES, type Who } from "#/modules/policy/decide";

const isOperation = (action: string): action is keyof typeof OPERATIONS => Object.hasOwn(OPERATIONS, action);
const OPERATION_ACTIONS: ReadonlyArray<Operation> = [...Object.keys(OPERATIONS).filter(isOperation), "environment.unprotect"];
export const ACTIONS: ReadonlyArray<Action> = [...PERMISSIONS, ...STORE_CHANGES, ...OPERATION_ACTIONS];

export const isAction = (name: string): name is Action => ACTIONS.some((action) => action === name);
const isPermission = (action: Action): action is Permission => PERMISSIONS.some((permission) => permission === action);

/** The permission a change needs beside its asks, where Cloud checks it: an operation's, and a Deploy's or retry's. */
const permissionOf = (action: Change): Permission | null => {
  if (isOperation(action)) return OPERATIONS[action].requires;
  return action === "deploy" || action === "retry" ? "changes:deploy" : null;
};

export type Where = { readonly lands: Lands | undefined; readonly protected: boolean; readonly approver: boolean };

type Row = {
  readonly action: Action;
  readonly effect: Decision["effect"];
  /** `destroys`: it asks or refuses only when it destroys or interrupts something. */
  readonly when: "always" | "destroys";
  readonly answers: "person" | "protector" | null;
  readonly reason: string | null;
  readonly rule: Decision["rule"];
};

const row = (action: Action, decision: Decision, when: Row["when"]): Row => ({
  action,
  effect: decision.effect,
  when: decision.effect === "ask" && decision.destroys === true ? "destroys" : when,
  answers: decision.effect === "ask" ? decision.who : null,
  reason: decision.effect === "deny" ? decision.reason : null,
  rule: decision.rule,
});

/** What `who` gets for `action` at `where`, as the gates decide it, for a write whose effects are not known yet. */
export const effective = (who: Who, action: Action, where: Where): Row => {
  if (isPermission(action)) return row(action, decide(who, action, { lands: reads(action) ? "reads" : where.lands }), "always");
  const change: Change = action;
  const needs = permissionOf(change);
  const lacking = needs === null ? null : decide(who, needs, { lands: where.lands ?? (isOperation(change) ? "organization" : "store") });
  if (lacking !== null && lacking.effect === "deny") return row(action, lacking, "always");
  const at = (destroys: boolean) => decide(who, change, {
    lands: where.lands,
    protected: where.protected,
    approver: where.approver,
    destroys,
    guarded: isOperation(change) || change === "environment.unprotect" || destroys,
  });
  const quiet = at(false);
  const destroying = at(true);
  return quiet.effect === destroying.effect ? row(action, quiet, "always") : row(action, destroying, "destroys");
};
