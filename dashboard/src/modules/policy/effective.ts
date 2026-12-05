import { PERMISSIONS, type Permission, reads } from "#/modules/organization/permissions";
import { OPERATIONS } from "#/modules/operations/operations";
import { type Answerer, type Asks, decide, type Decision, type Lands, STORE_CHANGES, type StoreChange, type Who } from "#/modules/policy/decide";

type InspectedOperation = keyof typeof OPERATIONS;
const INSPECTED_OPERATIONS = Object.keys(OPERATIONS) as ReadonlyArray<InspectedOperation>;

export type Inspected = Permission | StoreChange | InspectedOperation;
export const ACTIONS: ReadonlyArray<Inspected> = [...PERMISSIONS, ...STORE_CHANGES, ...INSPECTED_OPERATIONS];

export const isAction = (name: string): name is Inspected => ACTIONS.some((action) => action === name);
const isPermission = (action: Inspected): action is Permission => PERMISSIONS.some((permission) => permission === action);
const isStoreChange = (action: Inspected): action is StoreChange => STORE_CHANGES.some((change) => change === action);

/** The permission the Store checks for each change, restated from `needs` in ployz-store's command.rs. */
const STORE_NEEDS = {
  save: "changes:stage",
  sync: "changes:stage",
  deploy: "changes:deploy",
  retry: "changes:deploy",
  shut_down: "changes:deploy",
  cancel: "changes:deploy",
  remove: "environment:delete",
} as const satisfies Record<StoreChange, Permission>;

/** The changes that also need `changes:destroy` when they destroy something. */
const DESTROYING_NEEDS_DESTROY: ReadonlyArray<StoreChange> = ["save", "deploy", "retry", "shut_down"];

/** Where an operation lands: a Service's or Volume's in its Environment, the rest in the Organization. */
const operationLands = (operation: InspectedOperation, environment: Lands | undefined): Lands =>
  operation.startsWith("service.") || operation.startsWith("volume.") ? environment ?? "organization" : "organization";

export type Where = {
  readonly lands: Lands | undefined;
  readonly approver: boolean;
  readonly asks: Asks;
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

/** What `who` gets for `action` at `where`, as the gate and the Store decide it, for a change whose effects are not known yet. */
export const effective = (who: Who, action: Inspected, where: Where): Row => {
  if (isPermission(action)) return { action, ...outcome(decide(who, action, { lands: reads(action) ? "reads" : where.lands })), destroying: null };
  const lands = isStoreChange(action) ? where.lands : operationLands(action, where.lands);
  const at = (destroys: boolean) => {
    const needs: Permission[] = isStoreChange(action) ? [STORE_NEEDS[action]] : [OPERATIONS[action].requires];
    if (destroys && isStoreChange(action) && DESTROYING_NEEDS_DESTROY.includes(action)) needs.push("changes:destroy");
    const lacking = needs.map((permission) => decide(who, permission, { lands: lands ?? "store" })).find((decision) => decision.effect === "deny");
    return outcome(lacking ?? decide(who, action, { lands, approver: where.approver, asks: where.asks, destroys, confirms: !isStoreChange(action) && destroys }));
  };
  const quiet = at(false);
  const destroying = at(true);
  const same = quiet.effect === destroying.effect && quiet.rule.id === destroying.rule.id && quiet.answers === destroying.answers;
  return { action, ...quiet, destroying: same ? null : destroying };
};
