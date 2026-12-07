import { createContext, use } from "react";
import type { CanvasGroup, CanvasGroupColor } from "#/modules/canvas/canvas-groups";
import type { CanvasResourceType } from "./types";

export type CanvasGroupMemberRef = {
  resourceType: CanvasResourceType;
  resourceId: string;
};

export type CanvasGroupsContextValue = {
  groups: readonly CanvasGroup[];
  groupIdOf: (member: CanvasGroupMemberRef) => string | null;
  editingGroupId: string | null;
  setEditingGroupId: (groupId: string | null) => void;
  activeGroupId: string | null;
  enterGroup: (groupId: string) => void;
  createGroupForNode: (member: CanvasGroupMemberRef) => void;
  createGroupForGroup: (childGroupId: string) => void;
  assignNodeToGroup: (member: CanvasGroupMemberRef, groupId: string | null) => void;
  nestGroupInGroup: (groupId: string, parentGroupId: string | null) => void;
  renameGroup: (groupId: string, name: string) => void;
  setGroupColor: (groupId: string, color: CanvasGroupColor) => void;
  toggleGroupCollapsed: (groupId: string) => void;
  removeGroup: (groupId: string) => void;
};

export const CanvasGroupsContext = createContext<CanvasGroupsContextValue | null>(null);

export function useCanvasGroups(): CanvasGroupsContextValue | null {
  return use(CanvasGroupsContext);
}
