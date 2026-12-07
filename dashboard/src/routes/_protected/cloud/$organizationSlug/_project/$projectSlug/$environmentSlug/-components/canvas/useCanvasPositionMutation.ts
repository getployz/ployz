import { useEffect } from "react";
import { useServerFn } from "@tanstack/react-start";
import { useLoaderData } from "@tanstack/react-router";
import { createOptimisticAction, usePacedMutations, throttleStrategy } from "@tanstack/react-db";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { type OnNodeDrag } from "@xyflow/react";
import { getCanvasPositionsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { canvasPositionKey, type CanvasPlacement, type CanvasPosition, type UpdateCanvasPositionInput } from "#/modules/canvas/canvas-positions";
import { placeCanvasNodesServerFn, updateCanvasPositionServerFn } from "#/modules/canvas/canvas-positions.functions";
import type { CanvasPositionResourceType, CanvasResourceNode, FlowPosition } from "./types";

export type PositionWrite = {
  environmentId: string;
  resourceType: CanvasPositionResourceType;
  resourceId: string;
  x: number;
  y: number;
};

export function useCanvasPositionMutation(params: {
  organizationId: string;
  organizationSlug: string;
  projectSlug: string;
  environmentSlug: string;
  resolvePosition?: (node: CanvasResourceNode) => FlowPosition;
}) {
  const collection = getCanvasPositionsCollection(params.organizationSlug, useCollectionScope());
  const updatePosition = useServerFn(updateCanvasPositionServerFn);

  function writeLocalPosition(input: PositionWrite) {
    const nextX = Math.round(input.x);
    const nextY = Math.round(input.y);
    const collectionKey = canvasPositionKey(input);
    const existing = collection.get(collectionKey);
    const now = new Date();

    if (existing) {
      collection.update(collectionKey, (draft) => {
        draft["environmentId"] = input.environmentId;
        draft["resourceType"] = input.resourceType;
        draft["resourceId"] = input.resourceId;
        draft["x"] = nextX;
        draft["y"] = nextY;
        draft["updatedAt"] = now;
      });
      return;
    }

    collection.insert({
      id: crypto.randomUUID(),
      organizationId: params.organizationId,
      environmentId: input.environmentId,
      resourceType: input.resourceType,
      resourceId: input.resourceId,
      x: nextX,
      y: nextY,
      groupId: null,
      createdAt: now,
      updatedAt: now,
    });
  }

  const mutate = usePacedMutations({
    onMutate: (input: PositionWrite) => {
      writeLocalPosition(input);
    },
    mutationFn: async ({ transaction }) => {
      // A failed save rolls the drag back. A drag that goes on saves again, so one toast id keeps repeat refusals to one toast.
      await persistCanvasPositionBatch(
        transaction.mutations.map(async (m) => {
          // SAFETY: this paced mutation only writes canvas position rows; TanStack DB types `modified` as a generic mutation payload.
          const modified = m.modified as CanvasPosition;
          return updatePosition({ data: {
            organizationSlug: params.organizationSlug,
            environmentId: modified.environmentId,
            // SAFETY: the canvas writes only the types it draws.
            resourceType: modified.resourceType as CanvasPositionResourceType,
            resourceId: modified.resourceId,
            x: Math.round(modified.x),
            y: Math.round(modified.y),
          } });
        }),
        collection,
      ).catch((error: Error) => {
        toast.error(toErrorMessage(error, "The position couldn't be saved."), { id: "canvas-position-save" });
        throw error;
      });
    },
    strategy: throttleStrategy({ wait: 250, leading: false, trailing: true }),
  });

  const persistBatch = createOptimisticAction<readonly PositionWrite[]>({
    onMutate: (updates) => {
      for (const update of updates) writeLocalPosition(update);
    },
    mutationFn: async (updates) => {
      await persistCanvasPositionBatch(
        updates.map((update) => updatePosition({
          data: {
            organizationSlug: params.organizationSlug,
            environmentId: update.environmentId,
            resourceType: update.resourceType,
            resourceId: update.resourceId,
            x: Math.round(update.x),
            y: Math.round(update.y),
          },
        })),
        collection,
      );
    },
  });

  const savePositionsBatch = (updates: readonly PositionWrite[]) => {
    if (updates.length === 0) return;
    persistBatch(updates).when("settled").catch((error: Error) => {
      toast.error(toErrorMessage(error, "The position couldn't be saved."), { id: "canvas-position-save" });
    });
  };

  const onNodeDrag: OnNodeDrag<CanvasResourceNode> = (_event, node) => {
    if (node.type === "pending") return;
    const world = params.resolvePosition ? params.resolvePosition(node) : node.position;
    mutate({
      environmentId: node.data.environmentId,
      resourceType: node.data.resourceType,
      resourceId: node.data.resourceId,
      x: world.x,
      y: world.y,
    });
  };

  return {
    onNodeDrag,
    savePositionsBatch,
  };
}

export async function persistCanvasPositionBatch(
  writes: readonly Promise<Awaited<ReturnType<typeof updateCanvasPositionServerFn>>>[],
  collection: ReturnType<typeof getCanvasPositionsCollection>,
) {
  const results = await Promise.allSettled(writes);
  const committed = results.flatMap((result) => result.status === "fulfilled" ? [result.value.data] : []);
  if (committed.length) await collection.utils.writeUpsert(committed);
  const failure = results.find((result) => result.status === "rejected");
  if (!failure) return;
  // A server function rejects with an encoded PublicError, and TanStack DB turns a rejection that isn't an Error into "[object Object]".
  if (failure.reason instanceof Error) throw failure.reason;
  throw new Error(toErrorMessage(failure.reason, "The position couldn't be saved."), { cause: failure.reason });
}

/**
 * Places a node the user is creating where they put it: shown at once, saved in the background, and back to a free
 * spot (with a toast) if the save fails.
 */
export function usePlaceNewNode(organizationSlug: string) {
  const collection = getCanvasPositionsCollection(organizationSlug, useCollectionScope());
  const updatePosition = useServerFn(updateCanvasPositionServerFn);
  const { organizationId } = useLoaderData({ from: "/_protected/cloud/$organizationSlug" });
  const place = createOptimisticAction<Omit<UpdateCanvasPositionInput, "organizationSlug">>({
    onMutate: (input) => {
      const now = new Date();
      collection.insert({ ...input, id: crypto.randomUUID(), organizationId, x: Math.round(input.x), y: Math.round(input.y),
        groupId: input.groupId ?? null, createdAt: now, updatedAt: now });
    },
    mutationFn: (input) => persistCanvasPositionBatch([updatePosition({ data: { ...input, organizationSlug,
      x: Math.round(input.x), y: Math.round(input.y) } })], collection),
  });
  return (input: Omit<UpdateCanvasPositionInput, "organizationSlug">) => {
    place(input).when("settled").catch((error: Error) =>
      toast.error(toErrorMessage(error, "The new node's place couldn't be saved.")));
  };
}

const PLACEMENTS_NOT_SAVED = "The canvas couldn't save where it put new nodes.";

/**
 * Keeps the places the canvas gave nodes it drew without one (`canvasPlacements`), all in one write, the first time it
 * draws them. From then on they are stored like a dragged node's, so a drag of one node never moves another. A place
 * another tab or a person stored first wins; a failed save leaves the nodes where they are drawn and says so once.
 */
export function useKeepPlacements(organizationSlug: string, environmentId: string, placements: readonly CanvasPlacement[]) {
  const collection = getCanvasPositionsCollection(organizationSlug, useCollectionScope());
  const placeNodes = useServerFn(placeCanvasNodesServerFn);
  const { organizationId } = useLoaderData({ from: "/_protected/cloud/$organizationSlug" });
  const keep = createOptimisticAction<readonly CanvasPlacement[]>({
    onMutate: (nodes) => {
      const now = new Date();
      for (const node of nodes) {
        collection.insert({ ...node, id: crypto.randomUUID(), organizationId, environmentId, x: Math.round(node.x), y: Math.round(node.y),
          groupId: node.groupId ?? null, createdAt: now, updatedAt: now });
      }
    },
    mutationFn: async (nodes) => {
      const [answer] = await Promise.allSettled([placeNodes({ data: { organizationSlug, environmentId, nodes: [...nodes] } })]);
      if (answer.status === "fulfilled") return collection.utils.writeUpsert(answer.value.data);
      // A server function rejects with an encoded PublicError, which TanStack DB would show as "[object Object]".
      if (answer.reason instanceof Error) throw answer.reason;
      throw new Error(toErrorMessage(answer.reason, PLACEMENTS_NOT_SAVED), { cause: answer.reason });
    },
  });
  const asked = placements.map((node) => `${canvasPositionKey(node)}@${node.x},${node.y}`).join(" ");
  useEffect(() => {
    // The collection may hold a place this list was computed without, such as one this effect inserted a render ago.
    const unplaced = placements.filter((node) => !collection.has(canvasPositionKey(node)));
    if (unplaced.length === 0) return;
    keep(unplaced).when("settled").catch((error: Error) =>
      toast.error(toErrorMessage(error, PLACEMENTS_NOT_SAVED), { id: "canvas-placements-save" }));
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `asked` is `placements` by value; a new array of the same places asks nothing new.
  }, [asked]);
}
