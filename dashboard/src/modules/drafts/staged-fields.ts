import type { Patch, PatchEdit } from "@ployz/sdk";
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
  // SAFETY: `over` is a value of the field `edit` changes, so the edit from it is one of the same kind.
  return seen === undefined ? edit : { [Object.keys(edit)[0] ?? ""]: { ...changeOf(edit), from: over } } as PatchEdit;
}
