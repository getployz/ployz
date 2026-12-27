import type { Patch, PatchEdit, PatchServiceChange, RequestedServiceSpec } from "@ployz/sdk";
import { stagePatch } from "@ployz/sdk/config";
import { hashKey } from "@tanstack/react-query";

/** The field `edit` changes, as text that is the same for every edit of it. */
export const fieldOf = (edit: PatchEdit): string => {
  if ("var" in edit) return `var ${edit.var.key}`;
  if ("config" in edit) return `config ${edit.config.name}`;
  if ("volume" in edit) return `volume ${edit.volume.target}`;
  return Object.keys(edit)[0] ?? "";
};

/** The edits `patch` stages on Service `id`: none when it stages its removal. */
export const editsOn = (patch: Patch, id: string): ReadonlyArray<PatchEdit> => {
  const change = Object.entries(patch.services ?? {}).find(([service]) => service === id)?.[1];
  return change !== undefined && "edit" in change ? change.edit.edits : [];
};

/** The part of `patch` that changes a field, or adds a Service, that `other` does too; null when none does. */
export function sharedWith(patch: Patch, other: Patch): Patch | null {
  const services = Object.entries(patch.services ?? {}).flatMap(([id, change]) => {
    if (!("edit" in change)) return [];
    const fields = new Set(editsOn(other, id).map(fieldOf));
    const edits = change.edit.edits.filter((edit) => fields.has(fieldOf(edit)));
    return edits.length === 0 ? [] : [[id, { edit: { ...change.edit, edits } }] as const];
  });
  const drafts = (patch.new ?? []).filter(({ name }) => (other.new ?? []).some((draft) => draft.name === name));
  return services.length === 0 && drafts.length === 0 ? null
    : { namespace: patch.namespace, services: Object.fromEntries(services), new: drafts };
}

/** What `edit` changes: every edit holds the change of its one field. */
const changeOf = (edit: PatchEdit) => Object.values(edit)[0];

const sameValue = <Value>(one: Value, other: Value) => hashKey([one]) === hashKey([other]);

/** `edit` counted from the value `over` sets, both edits of one field. */
// SAFETY: `over` sets a value of the field `edit` changes, so the edit from it is one of the same kind.
const countedOver = (edit: PatchEdit, over: PatchEdit) => ({ [Object.keys(edit)[0] ?? ""]: { ...changeOf(edit), from: changeOf(over).to } }) as PatchEdit;

const editOf = (patch: Patch, id: string, field: string) => editsOn(patch, id).find((edit) => fieldOf(edit) === field);

/** What `patch` does to each Service, by its name. */
const changesIn = (patch: Patch) => new Map<string, PatchServiceChange | RequestedServiceSpec>([
  ...Object.values(patch.services ?? {}).map((change) => ["edit" in change ? change.edit.name : change.remove.name, change] as const),
  ...(patch.new ?? []).map((spec) => [spec.name, spec] as const),
]);

/** Whether it matters which of `patch` and `other` lands last: they leave a Service both change with other settings. */
export function orderMatters(patch: Patch, other: Patch): boolean {
  const theirs = changesIn(other);
  return [...changesIn(patch)].some(([name, change]) => theirs.has(name) && !sameValue(theirs.get(name), change));
}

/** `patch` with only the edits and new Services these keep, and every removal. */
function keeping(patch: Patch, edit: (id: string, edit: PatchEdit) => boolean, draft: (spec: RequestedServiceSpec) => boolean): Patch {
  const services = Object.entries(patch.services ?? {}).flatMap(([id, change]): Array<[string, PatchServiceChange]> => {
    if (!("edit" in change)) return [[id, change]];
    const edits = change.edit.edits.filter((one) => edit(id, one));
    return edits.length === 0 ? [] : [[id, { edit: { ...change.edit, edits } }]];
  });
  return { namespace: patch.namespace, services: Object.fromEntries(services), new: (patch.new ?? []).filter(draft) };
}

/**
 * `patch` less what a Deploy in `landing` is still setting to another value. The Servers may run the staged value now
 * and won't once that Deploy lands, so it can't leave staging yet.
 */
export const lessLanding = (patch: Patch, landing: ReadonlyArray<Patch>): Patch => keeping(patch,
  (id, edit) => !landing.some((sent) => {
    const sets = editOf(sent, id, fieldOf(edit));
    return sets !== undefined && !sameValue(changeOf(sets).to, changeOf(edit).to);
  }),
  (spec) => !landing.some((sent) => (sent.new ?? []).some((draft) => draft.name === spec.name && !sameValue(draft, spec))));

/** The part of `shipped` that may leave `staged` while the Deploys in `landing` still run. */
export function mayLeave(shipped: Patch, staged: Patch, landing: ReadonlyArray<Patch>): Patch {
  const free = lessLanding(staged, landing);
  return keeping(shipped, (id, edit) => editOf(free, id, fieldOf(edit)) !== undefined, ({ name }) => (free.new ?? []).some((draft) => draft.name === name));
}

/**
 * `staged` with `action` on it. A value set back while a Deploy in `landing` changes it is staged from the one it
 * replaces, where {@link stagePatch} alone would unstage it and leave that Deploy the last word.
 */
export function stageOver(staged: Patch, action: Parameters<typeof stagePatch>[1], landing: ReadonlyArray<Patch>): Patch {
  const next = stagePatch(staged, action);
  if (!("stage" in action)) return next;
  const { service_id: id, edit } = action.stage;
  const field = fieldOf(edit);
  const was = editOf(staged, id, field);
  if (was === undefined || editOf(next, id, field) !== undefined || !landing.some((sent) => editOf(sent, id, field) !== undefined)) return next;
  return stagePatch(next, { stage: { ...action.stage, edit: countedOver(edit, was) } });
}

/**
 * `edit` as `latest`, the edits staged on its Service now, takes it, when it was made over `shown`, the edits its maker
 * saw: one that left staging since landed, so the new edit counts from its value. Null when the field is staged with a
 * value its maker never saw.
 */
export function stagedOver(edit: PatchEdit, shown: ReadonlyArray<PatchEdit>, latest: ReadonlyArray<PatchEdit>): PatchEdit | null {
  const field = fieldOf(edit);
  const same = (edits: ReadonlyArray<PatchEdit>) => edits.find((one) => fieldOf(one) === field);
  const [seen, now] = [same(shown), same(latest)];
  const over = seen === undefined ? changeOf(edit).from : changeOf(seen).to;
  if (now !== undefined) return sameValue(changeOf(now).to, over) ? edit : null;
  return seen === undefined ? edit : countedOver(edit, seen);
}
