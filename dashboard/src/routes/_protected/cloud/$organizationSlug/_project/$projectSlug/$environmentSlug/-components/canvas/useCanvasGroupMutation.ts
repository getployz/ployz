import { useServerFn } from "@tanstack/react-start";
import { DeleteOperationItemNotFoundError } from "@tanstack/query-db-collection";
import { createOptimisticAction } from "@tanstack/react-db";
import { toast } from "sonner";
import { toErrorMessage } from "#/lib/error-message";
import { getCanvasGroupsCollection, getCanvasPositionsCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import type { CanvasGroup, CanvasGroupColor, CanvasGroupMemberInput } from "#/modules/canvas/canvas-groups";
import {
  assignCanvasNodesToGroupServerFn,
  createCanvasGroupServerFn,
  removeCanvasGroupServerFn,
  updateCanvasGroupServerFn,
} from "#/modules/canvas/canvas-groups.functions";
import { canvasPositionKey } from "#/modules/canvas/canvas-positions";
import { nextDefaultGroupName, type ReleasedNodePosition } from "./group-layout";
import { writeLatestCanvasPositions } from "./useCanvasPositionMutation";
import type { FlowPosition } from "./types";

async function deleteIfSynced<TKey extends string>(
  collection: { utils: { writeDelete: (key: TKey) => Promise<void> } },
  key: TKey,
) {
  try {
    await collection.utils.writeDelete(key);
  } catch (error) {
    if (error instanceof DeleteOperationItemNotFoundError) return;
    throw error;
  }
}

type CreateGroupInput = {
  name?: string;
  color?: CanvasGroupColor;
  collapsed?: boolean;
  parentGroupId?: string | null;
  position?: FlowPosition;
  members?: readonly CanvasGroupMemberInput[];
  childGroupIds?: readonly string[];
};

type CreateGroupPayload = CreateGroupInput & { id: string; resolvedName: string };

type UpdateGroupPayload = {
  groupId: string;
  name?: string;
  color?: CanvasGroupColor;
  collapsed?: boolean;
  parentGroupId?: string | null;
  positions?: readonly ReleasedNodePosition[];
};

type RemoveGroupPayload = {
  groupId: string;
  releasedPositions?: readonly ReleasedNodePosition[];
};

type AssignNodesPayload = {
  groupId: string | null;
  nodes: readonly CanvasGroupMemberInput[];
};

export function useCanvasGroupMutation(params: {
  organizationId: string;
  organizationSlug: string;
  environmentId: string;
  groups: readonly CanvasGroup[];
}) {
  const scope = useCollectionScope();
  const groupsCollection = getCanvasGroupsCollection(params.organizationSlug, scope);
  const positionsCollection = getCanvasPositionsCollection(params.organizationSlug, scope);

  const createGroupFn = useServerFn(createCanvasGroupServerFn);
  const updateGroupFn = useServerFn(updateCanvasGroupServerFn);
  const removeGroupFn = useServerFn(removeCanvasGroupServerFn);
  const assignNodesFn = useServerFn(assignCanvasNodesToGroupServerFn);

  const runCreate = createOptimisticAction<CreateGroupPayload>({
    onMutate: (input) => {
      const now = new Date();
      groupsCollection.insert({
        id: input.id,
        organizationId: params.organizationId,
        environmentId: params.environmentId,
        parentGroupId: input.parentGroupId ?? null,
        name: input.resolvedName,
        color: input.color ?? "neutral",
        collapsed: input.collapsed ?? false,
        createdAt: now,
        updatedAt: now,
      });

      if (input.position) {
        const key = canvasPositionKey({ resourceType: "group", resourceId: input.id });
        const x = Math.round(input.position.x);
        const y = Math.round(input.position.y);
        if (positionsCollection.has(key)) {
          positionsCollection.update(key, (draft) => {
            draft["x"] = x;
            draft["y"] = y;
            draft["groupId"] = null;
            draft["updatedAt"] = now;
          });
        } else {
          positionsCollection.insert({
            id: crypto.randomUUID(),
            organizationId: params.organizationId,
            environmentId: params.environmentId,
            resourceType: "group",
            resourceId: input.id,
            x,
            y,
            groupId: null,
            createdAt: now,
            updatedAt: now,
          });
        }
      }

      for (const member of input.members ?? []) {
        const key = canvasPositionKey(member);
        if (positionsCollection.has(key)) {
          positionsCollection.update(key, (draft) => {
            draft["groupId"] = input.id;
            if (member.x !== undefined) draft["x"] = Math.round(member.x);
            if (member.y !== undefined) draft["y"] = Math.round(member.y);
            draft["updatedAt"] = now;
          });
        } else {
          positionsCollection.insert({
            id: crypto.randomUUID(),
            organizationId: params.organizationId,
            environmentId: params.environmentId,
            resourceType: member.resourceType,
            resourceId: member.resourceId,
            x: Math.round(member.x ?? 0),
            y: Math.round(member.y ?? 0),
            groupId: input.id,
            createdAt: now,
            updatedAt: now,
          });
        }
      }

      for (const childId of input.childGroupIds ?? []) {
        if (!groupsCollection.has(childId)) continue;
        groupsCollection.update(childId, (draft) => {
          draft["parentGroupId"] = input.id;
          draft["updatedAt"] = now;
        });
      }
    },
    mutationFn: async (input) => {
      const [answer] = await Promise.allSettled([createGroupFn({
        data: {
          organizationSlug: params.organizationSlug,
          environmentId: params.environmentId,
          id: input.id,
          name: input.resolvedName,
          parentGroupId: input.parentGroupId,
          color: input.color,
          collapsed: input.collapsed,
          position: input.position ? { x: Math.round(input.position.x), y: Math.round(input.position.y) } : undefined,
          members: input.members ? [...input.members] : undefined,
          childGroupIds: input.childGroupIds ? [...input.childGroupIds] : undefined,
        },
      })]);
      if (answer.status === "rejected") {
        if (answer.reason instanceof Error) throw answer.reason;
        throw new Error(toErrorMessage(answer.reason, "The group couldn't be created."), { cause: answer.reason });
      }
      const { group, position, members, childGroups } = answer.value.data;
      await groupsCollection.utils.writeUpsert([group, ...childGroups]);
      const positionRows = [...(position ? [position] : []), ...members];
      if (positionRows.length > 0) await writeLatestCanvasPositions(positionsCollection, positionRows);
    },
  });

  const runUpdate = createOptimisticAction<UpdateGroupPayload>({
    onMutate: (input) => {
      const now = new Date();
      if (groupsCollection.has(input.groupId)) {
        groupsCollection.update(input.groupId, (draft) => {
          if (input.name !== undefined) draft["name"] = input.name.trim();
          if (input.color !== undefined) draft["color"] = input.color;
          if (input.collapsed !== undefined) draft["collapsed"] = input.collapsed;
          if (input.parentGroupId !== undefined) draft["parentGroupId"] = input.parentGroupId;
          draft["updatedAt"] = now;
        });
      }
      for (const pos of input.positions ?? []) {
        const key = canvasPositionKey(pos);
        const existing = positionsCollection.get(key);
        const nextX = Math.round(pos.x);
        const nextY = Math.round(pos.y);
        if (existing) {
          positionsCollection.update(key, (draft) => {
            draft["x"] = nextX;
            draft["y"] = nextY;
            draft["updatedAt"] = now;
          });
        } else {
          positionsCollection.insert({
            id: crypto.randomUUID(),
            organizationId: params.organizationId,
            environmentId: params.environmentId,
            resourceType: pos.resourceType,
            resourceId: pos.resourceId,
            x: nextX,
            y: nextY,
            groupId: null,
            createdAt: now,
            updatedAt: now,
          });
        }
      }
    },
    mutationFn: async (input) => {
      const [answer] = await Promise.allSettled([updateGroupFn({
        data: {
          organizationSlug: params.organizationSlug,
          environmentId: params.environmentId,
          groupId: input.groupId,
          name: input.name,
          color: input.color,
          collapsed: input.collapsed,
          parentGroupId: input.parentGroupId,
          positions: input.positions
            ? input.positions.map((pos) => ({
                resourceType: pos.resourceType,
                resourceId: pos.resourceId,
                x: Math.round(pos.x),
                y: Math.round(pos.y),
              }))
            : undefined,
        },
      })]);
      if (answer.status === "rejected") {
        if (answer.reason instanceof Error) throw answer.reason;
        throw new Error(toErrorMessage(answer.reason, "The group couldn't be updated."), { cause: answer.reason });
      }
      await groupsCollection.utils.writeUpsert([answer.value.data.group]);
      if (answer.value.data.positions.length > 0) {
        await writeLatestCanvasPositions(positionsCollection, answer.value.data.positions);
      }
    },
  });

  const runRemove = createOptimisticAction<RemoveGroupPayload>({
    onMutate: (input) => {
      const target = groupsCollection.get(input.groupId);
      if (!target) return;
      const promotedParentId = target.parentGroupId;
      const now = new Date();

      for (const group of groupsCollection.toArray) {
        if (group.environmentId === params.environmentId && group.parentGroupId === input.groupId) {
          groupsCollection.update(group.id, (draft) => {
            draft["parentGroupId"] = promotedParentId;
            draft["updatedAt"] = now;
          });
        }
      }

      for (const position of positionsCollection.toArray) {
        if (position.environmentId === params.environmentId && position.groupId === input.groupId) {
          const key = canvasPositionKey(position);
          positionsCollection.update(key, (draft) => {
            draft["groupId"] = promotedParentId;
            draft["updatedAt"] = now;
          });
        }
      }

      for (const released of input.releasedPositions ?? []) {
        const key = canvasPositionKey(released);
        const x = Math.round(released.x);
        const y = Math.round(released.y);
        if (positionsCollection.has(key)) {
          positionsCollection.update(key, (draft) => {
            draft["x"] = x;
            draft["y"] = y;
            draft["updatedAt"] = now;
          });
        }
      }

      const groupPosKey = canvasPositionKey({ resourceType: "group", resourceId: input.groupId });
      if (positionsCollection.has(groupPosKey)) positionsCollection.delete(groupPosKey);
      groupsCollection.delete(input.groupId);
    },
    mutationFn: async (input) => {
      const [answer] = await Promise.allSettled([removeGroupFn({
        data: {
          organizationSlug: params.organizationSlug,
          environmentId: params.environmentId,
          groupId: input.groupId,
          releasedPositions: input.releasedPositions ? [...input.releasedPositions] : undefined,
        },
      })]);
      if (answer.status === "rejected") {
        if (answer.reason instanceof Error) throw answer.reason;
        throw new Error(toErrorMessage(answer.reason, "The group couldn't be removed."), { cause: answer.reason });
      }
      const { childGroups, positions } = answer.value.data;
      if (childGroups.length > 0) await groupsCollection.utils.writeUpsert(childGroups);
      if (positions.length > 0) await writeLatestCanvasPositions(positionsCollection, positions);
      await deleteIfSynced(positionsCollection, canvasPositionKey({ resourceType: "group", resourceId: input.groupId }));
      await deleteIfSynced(groupsCollection, input.groupId);
    },
  });

  const runAssign = createOptimisticAction<AssignNodesPayload>({
    onMutate: (input) => {
      const now = new Date();
      for (const node of input.nodes) {
        const key = canvasPositionKey(node);
        if (positionsCollection.has(key)) {
          positionsCollection.update(key, (draft) => {
            draft["groupId"] = input.groupId;
            if (node.x !== undefined) draft["x"] = Math.round(node.x);
            if (node.y !== undefined) draft["y"] = Math.round(node.y);
            draft["updatedAt"] = now;
          });
        } else {
          positionsCollection.insert({
            id: crypto.randomUUID(),
            organizationId: params.organizationId,
            environmentId: params.environmentId,
            resourceType: node.resourceType,
            resourceId: node.resourceId,
            x: Math.round(node.x ?? 0),
            y: Math.round(node.y ?? 0),
            groupId: input.groupId,
            createdAt: now,
            updatedAt: now,
          });
        }
      }
    },
    mutationFn: async (input) => {
      const [answer] = await Promise.allSettled([assignNodesFn({
        data: {
          organizationSlug: params.organizationSlug,
          environmentId: params.environmentId,
          groupId: input.groupId,
          nodes: [...input.nodes],
        },
      })]);
      if (answer.status === "rejected") {
        if (answer.reason instanceof Error) throw answer.reason;
        throw new Error(toErrorMessage(answer.reason, "The node couldn't be moved to that group."), { cause: answer.reason });
      }
      if (answer.value.data.length > 0) await writeLatestCanvasPositions(positionsCollection, answer.value.data);
    },
  });

  function createGroupForNodes(input: CreateGroupInput): string {
    const id = crypto.randomUUID();
    const resolvedName = input.name?.trim() || nextDefaultGroupName(params.groups);
    runCreate({ ...input, id, resolvedName }).when("settled").catch((error: Error) => {
      toast.error(toErrorMessage(error, "The group couldn't be created."));
    });
    return id;
  }

  function updateGroup(input: UpdateGroupPayload) {
    runUpdate(input).when("settled").catch((error: Error) => {
      toast.error(toErrorMessage(error, "The group couldn't be updated."));
    });
  }

  function removeGroup(input: RemoveGroupPayload) {
    runRemove(input).when("settled").catch((error: Error) => {
      toast.error(toErrorMessage(error, "The group couldn't be removed."));
    });
  }

  function assignNodesToGroup(input: AssignNodesPayload) {
    if (input.nodes.length === 0) return;
    runAssign(input).when("settled").catch((error: Error) => {
      toast.error(toErrorMessage(error, "The node couldn't be moved to that group."));
    });
  }

  return {
    createGroupForNodes,
    updateGroup,
    removeGroup,
    assignNodesToGroup,
  };
}
