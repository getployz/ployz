import "@tanstack/react-start/server-only";
import { and, eq, inArray, sql } from "drizzle-orm";
import { Effect } from "effect";
import type { Actor } from "#/modules/identity/actor";
import { requireAccess } from "#/modules/organization/access.server";
import { withMutationResult } from "#/server/mutation-result.server";
import { Database } from "#/server/database.server";
import { NotFound, Validation } from "#/server/public-error";
import { canvasPositionKey, type PlaceCanvasNodesInput, type UpdateCanvasPositionInput } from "./canvas-positions";
import { environmentCanvasGroup, environmentCanvasNodePosition } from "./tables";

/** Verifies every requested group exists in the caller's `(organizationId, environmentId)` boundary. */
export const assertCanvasGroupsInEnvironment = (
  organizationId: string,
  environmentId: string,
  groupIds: readonly string[],
) => Effect.gen(function* () {
  const uniqueIds = [...new Set(groupIds)];
  if (uniqueIds.length === 0) return;
  const database = yield* Database;
  const rows = yield* database.drizzle
    .select({ id: environmentCanvasGroup.id })
    .from(environmentCanvasGroup)
    .where(and(
      eq(environmentCanvasGroup.organizationId, organizationId),
      eq(environmentCanvasGroup.environmentId, environmentId),
      inArray(environmentCanvasGroup.id, uniqueIds),
    ));
  if (rows.length !== uniqueIds.length) {
    return yield* new NotFound({ message: "The canvas group was not found.", userFacing: true });
  }
});

/**
 * Puts a node where the canvas dropped it. Positions are presentation, kept by Organization: a node is placed before
 * the Store creates it, in an Environment only the Store knows.
 */
export const updateCanvasPosition = Effect.fn("Canvas.updatePosition")(function* (actor: Actor, input: UpdateCanvasPositionInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:edit");
  return yield* withMutationResult(Effect.gen(function* () {
    const database = yield* Database;
    if (input.groupId !== undefined && input.groupId !== null) {
      if (input.resourceType === "group") {
        return yield* new Validation({
          message: "Use group parent updates to nest groups.",
          field: "groupId",
          userFacing: true,
        });
      }
      yield* assertCanvasGroupsInEnvironment(organization.id, input.environmentId, [input.groupId]);
    }
    const x = Math.round(input.x);
    const y = Math.round(input.y);
    const updateSet = input.groupId !== undefined
      ? { x, y, groupId: input.groupId, updatedAt: sql`now()` }
      : { x, y, updatedAt: sql`now()` };
    const [row] = yield* database.drizzle
      .insert(environmentCanvasNodePosition)
      .values({
        organizationId: organization.id,
        environmentId: input.environmentId,
        resourceType: input.resourceType,
        resourceId: input.resourceId,
        x,
        y,
        groupId: input.groupId ?? null,
        updatedAt: sql`now()`,
      })
      .onConflictDoUpdate({
        target: [environmentCanvasNodePosition.environmentId, environmentCanvasNodePosition.resourceType, environmentCanvasNodePosition.resourceId],
        setWhere: eq(environmentCanvasNodePosition.organizationId, organization.id),
        set: updateSet,
      })
      .returning();
    if (!row) return yield* Effect.die("PostgreSQL did not return the canvas position.");
    return row;
  }));
});

/**
 * Gives each node the canvas first drew without a place the place it drew it at, in one write. A node that has a place
 * keeps it: a second tab placing the same nodes, or a person's drag, is never overwritten. The answer is each node's
 * stored place, whoever wrote it.
 */
export const placeCanvasNodes = Effect.fn("Canvas.placeNodes")(function* (actor: Actor, input: PlaceCanvasNodesInput) {
  const { organization } = yield* requireAccess(actor, input.organizationSlug, "project:edit");
  return yield* withMutationResult(Effect.gen(function* () {
    const database = yield* Database;
    if (input.nodes.some((node) => node.resourceType === "group" && node.groupId != null)) {
      return yield* new Validation({
        message: "Use group parent updates to nest groups.",
        field: "groupId",
        userFacing: true,
      });
    }
    const groupIds = input.nodes.flatMap((node) => node.groupId != null ? [node.groupId] : []);
    yield* assertCanvasGroupsInEnvironment(organization.id, input.environmentId, groupIds);
    yield* database.drizzle
      .insert(environmentCanvasNodePosition)
      .values(input.nodes.map((node) => ({
        organizationId: organization.id,
        environmentId: input.environmentId,
        resourceType: node.resourceType,
        resourceId: node.resourceId,
        x: Math.round(node.x),
        y: Math.round(node.y),
        groupId: node.groupId ?? null,
      })))
      .onConflictDoNothing({
        target: [environmentCanvasNodePosition.environmentId, environmentCanvasNodePosition.resourceType, environmentCanvasNodePosition.resourceId],
      });
    const asked = new Set(input.nodes.map(canvasPositionKey));
    const rows = yield* database.drizzle.select().from(environmentCanvasNodePosition).where(and(
      eq(environmentCanvasNodePosition.organizationId, organization.id),
      eq(environmentCanvasNodePosition.environmentId, input.environmentId),
      inArray(environmentCanvasNodePosition.resourceId, input.nodes.map((node) => node.resourceId)),
    ));
    return rows.filter((row) => asked.has(canvasPositionKey(row)));
  }));
});
