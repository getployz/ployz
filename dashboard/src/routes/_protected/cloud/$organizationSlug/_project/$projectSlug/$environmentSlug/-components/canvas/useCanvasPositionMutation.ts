import { useEffect } from "react";
import { useServerFn } from "@tanstack/react-start";
import { useLoaderData } from "@tanstack/react-router";
import { createOptimisticAction } from "@tanstack/react-db";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { getCanvasPositionsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { canvasPositionKey, type CanvasPlacement, type CanvasPosition, type UpdateCanvasPositionInput } from "#/modules/canvas/canvas-positions";
import { placeCanvasNodesServerFn, updateCanvasPositionServerFn, updateCanvasPositionsBatchServerFn } from "#/modules/canvas/canvas-positions.functions";
import type { CanvasPositionResourceType } from "./types";

export type PositionWrite = {
  environmentId: string;
  resourceType: CanvasPositionResourceType;
  resourceId: string;
  x: number;
  y: number;
};

/**
 * Tracks the latest server `updatedAt` timestamp committed per position key for each collection,
 * so an older out-of-order server response cannot overwrite a newer drop or group assignment.
 */
const latestServerTimestampByCollection = new WeakMap<object, Map<string, number>>();

function timestampMs(value: Date | string): number {
  const ms = value instanceof Date ? value.getTime() : Date.parse(value);
  return Number.isNaN(ms) ? 0 : ms;
}

export async function writeLatestCanvasPositions(
  collection: ReturnType<typeof getCanvasPositionsCollection>,
  rows: readonly CanvasPosition[],
) {
  if (rows.length === 0) return;
  let byKey = latestServerTimestampByCollection.get(collection);
  if (!byKey) {
    byKey = new Map();
    latestServerTimestampByCollection.set(collection, byKey);
  }
  const fresh: CanvasPosition[] = [];
  for (const row of rows) {
    const key = canvasPositionKey(row);
    const nextMs = timestampMs(row.updatedAt);
    const previousMs = byKey.get(key);
    if (previousMs !== undefined && nextMs < previousMs) continue;
    byKey.set(key, nextMs);
    fresh.push(row);
  }
  if (fresh.length > 0) await collection.utils.writeUpsert(fresh);
}

export function useCanvasPositionMutation(params: {
  organizationId: string;
  organizationSlug: string;
  projectSlug: string;
  environmentSlug: string;
}) {
  const collection = getCanvasPositionsCollection(params.organizationSlug, useCollectionScope());
  const updatePosition = useServerFn(updateCanvasPositionServerFn);
  const updatePositionsBatch = useServerFn(updateCanvasPositionsBatchServerFn);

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

  const persistBatch = createOptimisticAction<readonly PositionWrite[]>({
    onMutate: (updates) => {
      for (const update of updates) writeLocalPosition(update);
    },
    mutationFn: async (updates) => {
      const [single] = updates;
      if (updates.length === 1 && single !== undefined) {
        await persistCanvasPositionBatch(
          [updatePosition({
            data: {
              organizationSlug: params.organizationSlug,
              environmentId: single.environmentId,
              resourceType: single.resourceType,
              resourceId: single.resourceId,
              x: Math.round(single.x),
              y: Math.round(single.y),
            },
          })],
          collection,
        );
        return;
      }
      const byEnvironment = new Map<string, PositionWrite[]>();
      for (const update of updates) {
        const list = byEnvironment.get(update.environmentId);
        if (list) list.push(update);
        else byEnvironment.set(update.environmentId, [update]);
      }
      const results = await Promise.allSettled([...byEnvironment].map(([environmentId, items]) =>
        updatePositionsBatch({
          data: {
            organizationSlug: params.organizationSlug,
            environmentId,
            positions: items.map((item) => ({
              resourceType: item.resourceType,
              resourceId: item.resourceId,
              x: Math.round(item.x),
              y: Math.round(item.y),
            })),
          },
        }),
      ));
      const committed = results.flatMap((result) => result.status === "fulfilled" ? result.value.data : []);
      if (committed.length > 0) await writeLatestCanvasPositions(collection, committed);
      const failure = results.find((result) => result.status === "rejected");
      if (!failure) return;
      if (failure.reason instanceof Error) throw failure.reason;
      throw new Error(toErrorMessage(failure.reason, "The position couldn't be saved."), { cause: failure.reason });
    },
  });

  const savePositionsBatch = (updates: readonly PositionWrite[]) => {
    if (updates.length === 0) return;
    persistBatch(updates).when("settled").catch((error: Error) => {
      toast.error(toErrorMessage(error, "The position couldn't be saved."), { id: "canvas-position-save" });
    });
  };

  return {
    savePositionsBatch,
  };
}

export async function persistCanvasPositionBatch(
  writes: readonly Promise<Awaited<ReturnType<typeof updateCanvasPositionServerFn>>>[],
  collection: ReturnType<typeof getCanvasPositionsCollection>,
) {
  const results = await Promise.allSettled(writes);
  const committed = results.flatMap((result) => result.status === "fulfilled" ? [result.value.data] : []);
  if (committed.length) await writeLatestCanvasPositions(collection, committed);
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
