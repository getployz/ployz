import { PERMISSIONS, type Permission, reads } from "#/modules/organization/permissions";
import { decide, type Decision, type Lands, STORE_CHANGES, type StoreChange, type Who } from "#/modules/policy/decide";

/**
 * What `ployz permissions` answers for: every permission and every Config Store change. A Cloud operation is left out:
 * whether it asks depends on what its plan changes, which only running it shows, and its permission is listed.
 */
export type Inspected = Permission | StoreChange;
export const ACTIONS: ReadonlyArray<Inspected> = [...PERMISSIONS, ...STORE_CHANGES];

export const isAction = (name: string): name is Inspected => ACTIONS.some((action) => action === name);
const isPermission = (action: Inspected): action is Permission => PERMISSIONS.some((permission) => permission === action);

/**
 * The permissions the Store checks for a change, restated from `needs` in ployz-store's command.rs; removing with no
 * Environment named removes the Project. One that destroys something also needs `changes:destroy`.
 */
const STORE_NEEDS = {
  save: ["changes:stage"],
  sync: ["changes:stage"],
  deploy: ["changes:deploy"],
  retry: ["changes:deploy"],
  cancel: ["changes:deploy"],
  shut_down: ["changes:deploy"],
  remove: ["environment:delete"],
} as const satisfies Record<StoreChange, ReadonlyArray<Permission>>;

const DESTROYS_WITH_PERMISSION: ReadonlyArray<StoreChange> = ["save", "deploy", "retry", "shut_down"];

export type Where = { readonly lands: Lands | undefined; readonly protected: boolean; readonly approver: boolean };

type Row = {
  readonly action: Inspected;
  readonly effect: Decision["effect"];
  /** `destroys`: it asks or refuses only when it destroys or interrupts something. */
  readonly when: "always" | "destroys";
  readonly answers: "person" | "protector" | null;
  readonly reason: string | null;
  readonly rule: Decision["rule"];
};

const row = (action: Inspected, decision: Decision, when: Row["when"]): Row => ({
  action,
  effect: decision.effect,
  when: decision.effect === "ask" && decision.destroys === true ? "destroys" : when,
  answers: decision.effect === "ask" ? decision.who : null,
  reason: decision.effect === "deny" ? decision.reason : null,
  rule: decision.rule,
});

/** What `who` gets for `action` at `where`, as the gate and the Store decide it, for a write whose effects are not known yet. */
export const effective = (who: Who, action: Inspected, where: Where): Row => {
  if (isPermission(action)) return row(action, decide(who, action, { lands: reads(action) ? "reads" : where.lands }), "always");
  const at = (destroys: boolean) => {
    const needs: Permission[] = [...STORE_NEEDS[action]];
    if (action === "remove" && where.lands === undefined) needs.push("project:delete");
    if (destroys && DESTROYS_WITH_PERMISSION.includes(action)) needs.push("changes:destroy");
    const lacking = needs.map((permission) => decide(who, permission, { lands: where.lands ?? "store" })).find((decision) => decision.effect === "deny");
    return lacking ?? decide(who, action, { lands: where.lands, protected: where.protected, approver: where.approver, destroys, guarded: destroys });
  };
  const quiet = at(false);
  const destroying = at(true);
  return quiet.effect === destroying.effect ? row(action, quiet, "always") : row(action, destroying, "destroys");
};
