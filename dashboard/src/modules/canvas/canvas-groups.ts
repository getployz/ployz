import { createSelectSchema } from "drizzle-orm/effect-schema";
import { Schema } from "effect";
import { canvasMemberResourceTypes, canvasResourceTypes, MAX_PLACED_NODES } from "./canvas-positions";
import { environmentCanvasGroup } from "./tables";

export const canvasGroupColors = ["neutral", "blue", "green", "amber", "purple"] as const;
export type CanvasGroupColor = (typeof canvasGroupColors)[number];

const row = createSelectSchema(environmentCanvasGroup);

/** A group frame on its Environment's canvas, as the Org Store syncs it. */
export const canvasGroupSchema = Schema.Struct({
  id: row.fields.id,
  organizationId: row.fields.organizationId,
  namespace: row.fields.namespace,
  parentGroupId: row.fields.parentGroupId,
  name: row.fields.name,
  color: row.fields.color,
  collapsed: row.fields.collapsed,
  createdAt: row.fields.createdAt,
  updatedAt: row.fields.updatedAt,
});
export type CanvasGroup = typeof canvasGroupSchema.Type;

const uuidSchema = Schema.String.check(Schema.isUUID());
const groupNameSchema = Schema.NonEmptyString.check(Schema.isMaxLength(80));
const groupColorSchema = Schema.Literals(canvasGroupColors);
const memberResourceTypeSchema = Schema.Literals(canvasMemberResourceTypes);

const canvasGroupMemberSchema = Schema.Struct({
  resourceType: memberResourceTypeSchema,
  resourceId: uuidSchema,
  x: Schema.optional(Schema.Finite),
  y: Schema.optional(Schema.Finite),
});
export type CanvasGroupMemberInput = typeof canvasGroupMemberSchema.Type;

export const createCanvasGroupSchema = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  namespace: Schema.NonEmptyString,
  id: Schema.optional(uuidSchema),
  name: groupNameSchema,
  parentGroupId: Schema.optional(Schema.NullOr(uuidSchema)),
  color: Schema.optional(groupColorSchema),
  collapsed: Schema.optional(Schema.Boolean),
  position: Schema.optional(Schema.Struct({
    x: Schema.Finite,
    y: Schema.Finite,
  })),
  members: Schema.optional(Schema.Array(canvasGroupMemberSchema).check(Schema.isMaxLength(MAX_PLACED_NODES))),
  childGroupIds: Schema.optional(Schema.Array(uuidSchema).check(Schema.isMaxLength(MAX_PLACED_NODES))),
});
export type CreateCanvasGroupInput = typeof createCanvasGroupSchema.Type;

export const canvasGroupPositionUpdateSchema = Schema.Struct({
  resourceType: Schema.Literals(canvasResourceTypes),
  resourceId: uuidSchema,
  x: Schema.Finite,
  y: Schema.Finite,
});
export type CanvasGroupPositionUpdate = typeof canvasGroupPositionUpdateSchema.Type;

export const updateCanvasGroupSchema = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  namespace: Schema.NonEmptyString,
  groupId: uuidSchema,
  name: Schema.optional(groupNameSchema),
  color: Schema.optional(groupColorSchema),
  collapsed: Schema.optional(Schema.Boolean),
  parentGroupId: Schema.optional(Schema.NullOr(uuidSchema)),
  positions: Schema.optional(Schema.Array(canvasGroupPositionUpdateSchema).check(Schema.isMaxLength(MAX_PLACED_NODES))),
});
export type UpdateCanvasGroupInput = typeof updateCanvasGroupSchema.Type;

export const removeCanvasGroupSchema = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  namespace: Schema.NonEmptyString,
  groupId: uuidSchema,
  releasedPositions: Schema.optional(Schema.Array(canvasGroupPositionUpdateSchema).check(Schema.isMaxLength(MAX_PLACED_NODES))),
});
export type RemoveCanvasGroupInput = typeof removeCanvasGroupSchema.Type;

export const assignCanvasNodesToGroupSchema = Schema.Struct({
  organizationSlug: Schema.NonEmptyString,
  namespace: Schema.NonEmptyString,
  groupId: Schema.NullOr(uuidSchema),
  nodes: Schema.Array(canvasGroupMemberSchema).check(Schema.isMinLength(1), Schema.isMaxLength(MAX_PLACED_NODES)),
});
export type AssignCanvasNodesToGroupInput = typeof assignCanvasNodesToGroupSchema.Type;

/**
 * Checks whether setting `groupId`'s parent to `nextParentGroupId` creates a cycle in `parents`.
 */
export function wouldCreateCanvasGroupCycle(
  parents: ReadonlyMap<string, string | null>,
  groupId: string,
  nextParentGroupId: string | null,
): boolean {
  if (nextParentGroupId === null) return false;
  if (nextParentGroupId === groupId) return true;
  const visited = new Set<string>([groupId]);
  let current: string | null | undefined = nextParentGroupId;
  while (current != null) {
    if (visited.has(current)) return true;
    visited.add(current);
    current = parents.get(current);
  }
  return false;
}

/**
 * Computes which canvas groups became empty after discarding member nodes, walking bottom-up
 * so nested groups whose children all emptied are pruned too while unrelated manually-created
 * empty groups stay untouched.
 */
export function findEmptyAffectedCanvasGroups(
  parents: ReadonlyMap<string, string | null>,
  liveMembers: readonly { readonly groupId: string | null }[],
  affectedGroupIds: ReadonlySet<string>,
): string[] {
  if (affectedGroupIds.size === 0) return [];
  const liveMemberCounts = new Map<string, number>();
  for (const row of liveMembers) {
    if (row.groupId !== null) {
      liveMemberCounts.set(row.groupId, (liveMemberCounts.get(row.groupId) ?? 0) + 1);
    }
  }
  const childCounts = new Map<string, number>();
  for (const parentId of parents.values()) {
    if (parentId !== null) {
      childCounts.set(parentId, (childCounts.get(parentId) ?? 0) + 1);
    }
  }

  const removedGroupIds: string[] = [];
  const removed = new Set<string>();
  const queue = [...affectedGroupIds];
  while (queue.length > 0) {
    const groupId = queue.pop();
    if (groupId === undefined || removed.has(groupId) || !parents.has(groupId)) continue;
    if ((liveMemberCounts.get(groupId) ?? 0) > 0) continue;
    if ((childCounts.get(groupId) ?? 0) > 0) continue;
    removed.add(groupId);
    removedGroupIds.push(groupId);
    const parentId = parents.get(groupId) ?? null;
    if (parentId !== null) {
      childCounts.set(parentId, Math.max(0, (childCounts.get(parentId) ?? 1) - 1));
      if (affectedGroupIds.has(parentId)) queue.push(parentId);
    }
  }
  return removedGroupIds;
}
