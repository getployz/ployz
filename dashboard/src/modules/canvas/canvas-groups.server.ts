import "@tanstack/react-start/server-only";
import { and, eq, inArray, sql } from "drizzle-orm";
import type { PgUpdateSetSource } from "drizzle-orm/pg-core";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { Database, isUniqueViolation } from "#/server/database.server";
import { withMutationResult } from "#/server/mutation-result.server";
import { Conflict, NotFound, Validation } from "#/server/public-error";
import {
  findEmptyAffectedCanvasGroups,
  wouldCreateCanvasGroupCycle,
  type AssignCanvasNodesToGroupInput,
  type CanvasGroupMemberInput,
  type CreateCanvasGroupInput,
  type RemoveCanvasGroupInput,
  type UpdateCanvasGroupInput,
} from "./canvas-groups";
import { canvasPositionKey } from "./canvas-positions";
import { assertCanvasGroupsInEnvironment } from "./canvas-positions.server";
import { environmentCanvasGroup, environmentCanvasNodePosition } from "./tables";

const cycleRefusal = () =>
  new Validation({
    message: "A group cannot be nested inside itself or one of its descendants.",
    field: "parentGroupId",
    userFacing: true,
  });

const groupNotFound = () =>
  new NotFound({
    message: "The canvas group was not found.",
    userFacing: true,
  });

const normalizeGroupName = (raw: string) => {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return Effect.fail(new Validation({
      message: "Group name cannot be empty.",
      field: "name",
      userFacing: true,
    }));
  }
  return Effect.succeed(trimmed);
};

function dedupeByPositionKey<T extends { readonly resourceType: string; readonly resourceId: string }>(
  items: readonly T[],
): T[] {
  const byKey = new Map<string, T>();
  for (const item of items) byKey.set(canvasPositionKey(item), item);
  return [...byKey.values()];
}

const lockEnvironmentGroupHierarchy = (organizationId: string, namespace: string) =>
  Effect.gen(function* () {
    const database = yield* Database;
    const lockKey = `canvas-group:${organizationId}:${namespace}`;
    yield* database.drizzle.execute(
      sql`SELECT pg_advisory_xact_lock(hashtextextended(${lockKey}, 0::bigint))`,
    );
  });

const lockEnvironmentGroupParents = (organizationId: string, namespace: string) =>
  Effect.gen(function* () {
    yield* lockEnvironmentGroupHierarchy(organizationId, namespace);
    const database = yield* Database;
    const rows = yield* database.drizzle
      .select({
        id: environmentCanvasGroup.id,
        parentGroupId: environmentCanvasGroup.parentGroupId,
      })
      .from(environmentCanvasGroup)
      .where(and(
        eq(environmentCanvasGroup.organizationId, organizationId),
        eq(environmentCanvasGroup.namespace, namespace),
      ))
      .orderBy(environmentCanvasGroup.id)
      .for("update");
    return new Map(rows.map((row) => [row.id, row.parentGroupId]));
  });

function collectDescendantGroupIds(parents: ReadonlyMap<string, string | null>, rootGroupId: string): Set<string> {
  const descendants = new Set<string>();
  for (const id of parents.keys()) {
    if (id === rootGroupId) continue;
    const visited = new Set<string>([id]);
    let current = parents.get(id) ?? null;
    while (current !== null && !visited.has(current)) {
      if (current === rootGroupId) {
        descendants.add(id);
        break;
      }
      visited.add(current);
      current = parents.get(current) ?? null;
    }
  }
  return descendants;
}

const upsertNodeGroupMemberships = (
  organizationId: string,
  namespace: string,
  groupId: string | null,
  nodes: readonly CanvasGroupMemberInput[],
) =>
  Effect.gen(function* () {
    const database = yield* Database;
    const updated: (typeof environmentCanvasNodePosition.$inferSelect)[] = [];
    for (const node of dedupeByPositionKey(nodes)) {
      const updateSet: PgUpdateSetSource<typeof environmentCanvasNodePosition> = {
        groupId,
        updatedAt: sql`now()`,
      };
      if (node.x !== undefined) updateSet.x = Math.round(node.x);
      if (node.y !== undefined) updateSet.y = Math.round(node.y);
      const [row] = yield* database.drizzle
        .insert(environmentCanvasNodePosition)
        .values({
          organizationId,
          namespace,
          resourceType: node.resourceType,
          resourceId: node.resourceId,
          x: Math.round(node.x ?? 0),
          y: Math.round(node.y ?? 0),
          groupId,
          updatedAt: sql`now()`,
        })
        .onConflictDoUpdate({
          target: [
            environmentCanvasNodePosition.organizationId,
            environmentCanvasNodePosition.namespace,
            environmentCanvasNodePosition.resourceType,
            environmentCanvasNodePosition.resourceId,
          ],
          setWhere: eq(environmentCanvasNodePosition.organizationId, organizationId),
          set: updateSet,
        })
        .returning();
      if (!row) return yield* Effect.die("PostgreSQL did not return the canvas position.");
      updated.push(row);
    }
    return updated;
  });

/**
 * Creates a canvas group frame and atomically records its optional position, member assignments, and reparented child groups.
 */
export const createCanvasGroup = Effect.fn("Canvas.createGroup")(function* (actor: Actor, input: CreateCanvasGroupInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:edit");
  const name = yield* normalizeGroupName(input.name);
  return yield* withMutationResult(Effect.gen(function* () {
    const database = yield* Database;
    const parents = yield* lockEnvironmentGroupParents(organization.id, input.namespace);
    const parentGroupId = input.parentGroupId ?? null;
    if (parentGroupId !== null) {
      if (input.id !== undefined && parentGroupId === input.id) return yield* cycleRefusal();
      if (!parents.has(parentGroupId)) return yield* groupNotFound();
    }

    const childGroupIds = [...new Set(input.childGroupIds ?? [])];
    for (const childId of childGroupIds) {
      if (input.id !== undefined && childId === input.id) return yield* cycleRefusal();
      if (!parents.has(childId)) return yield* groupNotFound();
    }

    const values: typeof environmentCanvasGroup.$inferInsert = {
      organizationId: organization.id,
      namespace: input.namespace,
      parentGroupId,
      name,
      color: input.color ?? "neutral",
      collapsed: input.collapsed ?? false,
    };
    if (input.id !== undefined) values.id = input.id;

    const [group] = yield* database.drizzle
      .insert(environmentCanvasGroup)
      .values(values)
      .returning()
      .pipe(
        Effect.catchIf(isUniqueViolation, () =>
          Effect.fail(new Conflict({ message: "A canvas group with that ID already exists.", userFacing: true })),
        ),
      );
    if (!group) return yield* Effect.die("PostgreSQL did not return the canvas group.");

    const nextParents = new Map(parents);
    nextParents.set(group.id, parentGroupId);
    for (const childId of childGroupIds) {
      if (wouldCreateCanvasGroupCycle(nextParents, childId, group.id)) {
        return yield* cycleRefusal();
      }
      nextParents.set(childId, group.id);
    }

    const childGroups = childGroupIds.length === 0
      ? []
      : yield* database.drizzle
          .update(environmentCanvasGroup)
          .set({ parentGroupId: group.id, updatedAt: sql`now()` })
          .where(and(
            eq(environmentCanvasGroup.organizationId, organization.id),
            eq(environmentCanvasGroup.namespace, input.namespace),
            inArray(environmentCanvasGroup.id, childGroupIds),
          ))
          .returning();

    let position: typeof environmentCanvasNodePosition.$inferSelect | null = null;
    if (input.position !== undefined) {
      const x = Math.round(input.position.x);
      const y = Math.round(input.position.y);
      const [row] = yield* database.drizzle
        .insert(environmentCanvasNodePosition)
        .values({
          organizationId: organization.id,
          namespace: input.namespace,
          resourceType: "group",
          resourceId: group.id,
          x,
          y,
          groupId: null,
          updatedAt: sql`now()`,
        })
        .onConflictDoUpdate({
          target: [
            environmentCanvasNodePosition.organizationId,
            environmentCanvasNodePosition.namespace,
            environmentCanvasNodePosition.resourceType,
            environmentCanvasNodePosition.resourceId,
          ],
          setWhere: eq(environmentCanvasNodePosition.organizationId, organization.id),
          set: { x, y, groupId: null, updatedAt: sql`now()` },
        })
        .returning();
      if (!row) return yield* Effect.die("PostgreSQL did not return the canvas group position.");
      position = row;
    }

    const members = input.members && input.members.length > 0
      ? yield* upsertNodeGroupMemberships(organization.id, input.namespace, group.id, input.members)
      : [];

    return { group, position, members, childGroups };
  }));
});

/**
 * Updates a canvas group's metadata or parent group, refusing cycles and cross-organization or cross-environment parents.
 */
export const updateCanvasGroup = Effect.fn("Canvas.updateGroup")(function* (actor: Actor, input: UpdateCanvasGroupInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:edit");
  const name = input.name !== undefined ? yield* normalizeGroupName(input.name) : undefined;
  return yield* withMutationResult(Effect.gen(function* () {
    const database = yield* Database;
    if (input.parentGroupId !== undefined) {
      const parents = yield* lockEnvironmentGroupParents(organization.id, input.namespace);
      if (!parents.has(input.groupId)) return yield* groupNotFound();
      if (input.parentGroupId !== null) {
        if (input.parentGroupId === input.groupId) return yield* cycleRefusal();
        if (!parents.has(input.parentGroupId)) return yield* groupNotFound();
        if (wouldCreateCanvasGroupCycle(parents, input.groupId, input.parentGroupId)) {
          return yield* cycleRefusal();
        }
      }
    } else {
      yield* lockEnvironmentGroupHierarchy(organization.id, input.namespace);
    }

    const updateSet: PgUpdateSetSource<typeof environmentCanvasGroup> = {
      updatedAt: sql`now()`,
    };
    if (name !== undefined) updateSet.name = name;
    if (input.color !== undefined) updateSet.color = input.color;
    if (input.collapsed !== undefined) updateSet.collapsed = input.collapsed;
    if (input.parentGroupId !== undefined) updateSet.parentGroupId = input.parentGroupId;

    const [row] = yield* database.drizzle
      .update(environmentCanvasGroup)
      .set(updateSet)
      .where(and(
        eq(environmentCanvasGroup.id, input.groupId),
        eq(environmentCanvasGroup.organizationId, organization.id),
        eq(environmentCanvasGroup.namespace, input.namespace),
      ))
      .returning();
    if (!row) return yield* groupNotFound();

    const positions: (typeof environmentCanvasNodePosition.$inferSelect)[] = [];
    if (input.positions && input.positions.length > 0) {
      const deduped = new Map<string, (typeof input.positions)[number]>();
      for (const pos of input.positions) {
        deduped.set(canvasPositionKey(pos), pos);
      }
      for (const pos of deduped.values()) {
        const x = Math.round(pos.x);
        const y = Math.round(pos.y);
        const [saved] = yield* database.drizzle
          .insert(environmentCanvasNodePosition)
          .values({
            organizationId: organization.id,
            namespace: input.namespace,
            resourceType: pos.resourceType,
            resourceId: pos.resourceId,
            x,
            y,
            groupId: null,
            updatedAt: sql`now()`,
          })
          .onConflictDoUpdate({
            target: [
              environmentCanvasNodePosition.organizationId,
              environmentCanvasNodePosition.namespace,
              environmentCanvasNodePosition.resourceType,
              environmentCanvasNodePosition.resourceId,
            ],
            setWhere: eq(environmentCanvasNodePosition.organizationId, organization.id),
            set: { x, y, updatedAt: sql`now()` },
          })
          .returning();
        if (saved) positions.push(saved);
      }
    }

    return { group: row, positions };
  }));
});

/**
 * Removes a canvas group, promoting direct child groups and members to its parent group and applying any released positions.
 * Idempotent if the group is already absent.
 */
export const removeCanvasGroup = Effect.fn("Canvas.removeGroup")(function* (actor: Actor, input: RemoveCanvasGroupInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:edit");
  return yield* withMutationResult(Effect.gen(function* () {
    const database = yield* Database;
    const parents = yield* lockEnvironmentGroupParents(organization.id, input.namespace);
    if (!parents.has(input.groupId)) {
      return { removed: false, childGroups: [], positions: [] };
    }
    const parentGroupId = parents.get(input.groupId) ?? null;
    const promotedDescendantGroupIds = collectDescendantGroupIds(parents, input.groupId);

    const childGroups = yield* database.drizzle
      .update(environmentCanvasGroup)
      .set({ parentGroupId, updatedAt: sql`now()` })
      .where(and(
        eq(environmentCanvasGroup.organizationId, organization.id),
        eq(environmentCanvasGroup.namespace, input.namespace),
        eq(environmentCanvasGroup.parentGroupId, input.groupId),
      ))
      .returning();

    const reparentedPositions = yield* database.drizzle
      .update(environmentCanvasNodePosition)
      .set({ groupId: parentGroupId, updatedAt: sql`now()` })
      .where(and(
        eq(environmentCanvasNodePosition.organizationId, organization.id),
        eq(environmentCanvasNodePosition.namespace, input.namespace),
        eq(environmentCanvasNodePosition.groupId, input.groupId),
      ))
      .returning();

    const descendantMemberRows = promotedDescendantGroupIds.size === 0
      ? []
      : yield* database.drizzle
          .select({
            resourceType: environmentCanvasNodePosition.resourceType,
            resourceId: environmentCanvasNodePosition.resourceId,
          })
          .from(environmentCanvasNodePosition)
          .where(and(
            eq(environmentCanvasNodePosition.organizationId, organization.id),
            eq(environmentCanvasNodePosition.namespace, input.namespace),
            inArray(environmentCanvasNodePosition.groupId, [...promotedDescendantGroupIds]),
          ));

    const eligibleLeafKeys = new Set<string>([
      ...reparentedPositions.map((row) => canvasPositionKey(row)),
      ...descendantMemberRows.map((row) => canvasPositionKey(row)),
    ]);

    const positionsByKey = new Map(reparentedPositions.map((row) => [canvasPositionKey(row), row]));
    for (const released of dedupeByPositionKey(input.releasedPositions ?? [])) {
      const key = canvasPositionKey(released);
      const x = Math.round(released.x);
      const y = Math.round(released.y);

      if (released.resourceType === "group") {
        if (!promotedDescendantGroupIds.has(released.resourceId)) continue;
        const [row] = yield* database.drizzle
          .insert(environmentCanvasNodePosition)
          .values({
            organizationId: organization.id,
            namespace: input.namespace,
            resourceType: "group",
            resourceId: released.resourceId,
            x,
            y,
            groupId: null,
            updatedAt: sql`now()`,
          })
          .onConflictDoUpdate({
            target: [
              environmentCanvasNodePosition.organizationId,
              environmentCanvasNodePosition.namespace,
              environmentCanvasNodePosition.resourceType,
              environmentCanvasNodePosition.resourceId,
            ],
            setWhere: eq(environmentCanvasNodePosition.organizationId, organization.id),
            set: { x, y, updatedAt: sql`now()` },
          })
          .returning();
        if (!row) return yield* Effect.die("PostgreSQL did not return the released canvas position.");
        positionsByKey.set(key, row);
        continue;
      }

      if (!eligibleLeafKeys.has(key)) continue;
      const [row] = yield* database.drizzle
        .update(environmentCanvasNodePosition)
        .set({ x, y, updatedAt: sql`now()` })
        .where(and(
          eq(environmentCanvasNodePosition.organizationId, organization.id),
          eq(environmentCanvasNodePosition.namespace, input.namespace),
          eq(environmentCanvasNodePosition.resourceType, released.resourceType),
          eq(environmentCanvasNodePosition.resourceId, released.resourceId),
        ))
        .returning();
      if (row) positionsByKey.set(key, row);
    }

    yield* database.drizzle
      .delete(environmentCanvasNodePosition)
      .where(and(
        eq(environmentCanvasNodePosition.organizationId, organization.id),
        eq(environmentCanvasNodePosition.namespace, input.namespace),
        eq(environmentCanvasNodePosition.resourceType, "group"),
        eq(environmentCanvasNodePosition.resourceId, input.groupId),
      ));

    yield* database.drizzle
      .delete(environmentCanvasGroup)
      .where(and(
        eq(environmentCanvasGroup.id, input.groupId),
        eq(environmentCanvasGroup.organizationId, organization.id),
        eq(environmentCanvasGroup.namespace, input.namespace),
      ));

    return { removed: true, childGroups, positions: [...positionsByKey.values()] };
  }));
});

/**
 * Assigns (or unassigns when `groupId` is null) canvas nodes to a group, optionally updating their coordinates in one transaction.
 */
export const assignCanvasNodesToGroup = Effect.fn("Canvas.assignNodesToGroup")(function* (
  actor: Actor,
  input: AssignCanvasNodesToGroupInput,
) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:edit");
  return yield* withMutationResult(Effect.gen(function* () {
    yield* lockEnvironmentGroupHierarchy(organization.id, input.namespace);
    if (input.groupId !== null) {
      yield* assertCanvasGroupsInEnvironment(organization.id, input.namespace, [input.groupId]);
    }
    return yield* upsertNodeGroupMemberships(organization.id, input.namespace, input.groupId, input.nodes);
  }));
});

export type EnvironmentResourceIds = {
  readonly services: ReadonlySet<string>;
  readonly volumes: ReadonlySet<string>;
  readonly configs: ReadonlySet<string>;
};

/**
 * Deletes canvas member positions for the exact resources removed by a Config Store Discard,
 * and removes any canvas groups that those discarded members left completely empty (preserving
 * manually created empty groups and concurrent in-flight placements).
 */
export const pruneDiscardedCanvasGroups = Effect.fn("Canvas.pruneDiscardedGroups")(function* (
  organizationId: string,
  namespace: string,
  discarded: EnvironmentResourceIds,
) {
  return yield* withMutationResult(Effect.gen(function* () {
    const database = yield* Database;
    const parents = yield* lockEnvironmentGroupParents(organizationId, namespace);
    const memberRows = yield* database.drizzle
      .select({
        id: environmentCanvasNodePosition.id,
        resourceType: environmentCanvasNodePosition.resourceType,
        resourceId: environmentCanvasNodePosition.resourceId,
        groupId: environmentCanvasNodePosition.groupId,
      })
      .from(environmentCanvasNodePosition)
      .where(and(
        eq(environmentCanvasNodePosition.organizationId, organizationId),
        eq(environmentCanvasNodePosition.namespace, namespace),
        inArray(environmentCanvasNodePosition.resourceType, ["service", "volume", "config"]),
      ));

    const isDiscarded = (resourceType: string, resourceId: string) => {
      if (resourceType === "service") return discarded.services.has(resourceId);
      if (resourceType === "volume") return discarded.volumes.has(resourceId);
      if (resourceType === "config") return discarded.configs.has(resourceId);
      return false;
    };

    const discardedRows: typeof memberRows = [];
    const remainingRows: typeof memberRows = [];
    for (const row of memberRows) {
      if (isDiscarded(row.resourceType, row.resourceId)) discardedRows.push(row);
      else remainingRows.push(row);
    }

    if (discardedRows.length === 0) {
      const emptyGroupIds: string[] = [];
      return { removedGroupIds: emptyGroupIds, removedPositionCount: 0 };
    }

    yield* database.drizzle
      .delete(environmentCanvasNodePosition)
      .where(and(
        eq(environmentCanvasNodePosition.organizationId, organizationId),
        eq(environmentCanvasNodePosition.namespace, namespace),
        inArray(environmentCanvasNodePosition.id, discardedRows.map((row) => row.id)),
      ));

    const affectedGroupIds = new Set<string>();
    for (const row of discardedRows) {
      if (row.groupId !== null) affectedGroupIds.add(row.groupId);
    }

    const removedGroupIds = findEmptyAffectedCanvasGroups(parents, remainingRows, affectedGroupIds);
    if (removedGroupIds.length > 0) {
      yield* database.drizzle
        .delete(environmentCanvasNodePosition)
        .where(and(
          eq(environmentCanvasNodePosition.organizationId, organizationId),
          eq(environmentCanvasNodePosition.namespace, namespace),
          eq(environmentCanvasNodePosition.resourceType, "group"),
          inArray(environmentCanvasNodePosition.resourceId, removedGroupIds),
        ));

      yield* database.drizzle
        .delete(environmentCanvasGroup)
        .where(and(
          eq(environmentCanvasGroup.organizationId, organizationId),
          eq(environmentCanvasGroup.namespace, namespace),
          inArray(environmentCanvasGroup.id, removedGroupIds),
        ));
    }

    return { removedGroupIds, removedPositionCount: discardedRows.length };
  }));
});
