import type { ReactElement } from "react";
import { CheckIcon, FolderIcon, FolderMinusIcon, PlusIcon } from "lucide-react";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuGroup,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger,
} from "#/components/ui/context-menu";
import {
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "#/components/ui/dropdown-menu";
import type { CanvasGroup } from "#/modules/canvas/canvas-groups";
import { useCanvasGroups, type CanvasGroupMemberRef } from "./CanvasGroupsContext";
import { isDescendantGroup } from "./group-layout";

export type GroupMenuTarget =
  | { kind: "node"; member: CanvasGroupMemberRef }
  | { kind: "group"; groupId: string };

function resolveMenuState(groups: readonly CanvasGroup[], target: GroupMenuTarget, currentGroupId: string | null) {
  const validGroups = groups
    .filter((group) => {
      if (target.kind !== "group") return true;
      return group.id !== target.groupId && !isDescendantGroup(groups, group.id, target.groupId);
    })
    .sort((a, b) => a.name.localeCompare(b.name));

  return {
    validGroups,
    currentGroupId,
    removeLabel: target.kind === "group" ? "Move to top level" : "Remove from group",
  };
}

/**
 * `Group ▸` submenu for right-click context menus on Services, Volumes, Configs, and Groups.
 * Renders nothing when mounted outside a canvas with groups context (e.g. phone list or isolated tests).
 */
export function GroupContextSubmenu({ target }: { target: GroupMenuTarget }) {
  const ctx = useCanvasGroups();
  if (!ctx) return null;

  const currentGroupId = target.kind === "node"
    ? ctx.groupIdOf(target.member)
    : ctx.groups.find((group) => group.id === target.groupId)?.parentGroupId ?? null;
  const { validGroups, removeLabel } = resolveMenuState(ctx.groups, target, currentGroupId);

  const onNew = () => {
    if (target.kind === "node") ctx.createGroupForNode(target.member);
    else ctx.createGroupForGroup(target.groupId);
  };

  const onSelectGroup = (groupId: string) => {
    if (groupId === currentGroupId) return;
    if (target.kind === "node") ctx.assignNodeToGroup(target.member, groupId);
    else ctx.nestGroupInGroup(target.groupId, groupId);
  };

  const onRemove = () => {
    if (target.kind === "node") ctx.assignNodeToGroup(target.member, null);
    else ctx.nestGroupInGroup(target.groupId, null);
  };

  return (
    <ContextMenuSub>
      <ContextMenuSubTrigger>
        <FolderIcon />
        Group
      </ContextMenuSubTrigger>
      <ContextMenuSubContent>
        <ContextMenuGroup>
          <ContextMenuItem onClick={onNew}>
            <PlusIcon />
            New
          </ContextMenuItem>
        </ContextMenuGroup>
        {validGroups.length > 0 && (
          <>
            <ContextMenuSeparator />
            <ContextMenuGroup>
              {validGroups.map((group) => (
                <ContextMenuItem key={group.id} onClick={() => onSelectGroup(group.id)}>
                  <span className="flex size-4 shrink-0 items-center justify-center">
                    {currentGroupId === group.id ? <CheckIcon className="size-3.5" /> : null}
                  </span>
                  <span className="truncate">{group.name}</span>
                </ContextMenuItem>
              ))}
            </ContextMenuGroup>
          </>
        )}
        {currentGroupId !== null && (
          <>
            <ContextMenuSeparator />
            <ContextMenuGroup>
              <ContextMenuItem onClick={onRemove}>
                <FolderMinusIcon />
                {removeLabel}
              </ContextMenuItem>
            </ContextMenuGroup>
          </>
        )}
      </ContextMenuSubContent>
    </ContextMenuSub>
  );
}

/** `Group ▸` submenu for a group header's `⋮` dropdown menu. */
export function GroupDropdownSubmenu({ groupId }: { groupId: string }) {
  const ctx = useCanvasGroups();
  if (!ctx) return null;

  const target: GroupMenuTarget = { kind: "group", groupId };
  const currentGroupId = ctx.groups.find((group) => group.id === groupId)?.parentGroupId ?? null;
  const { validGroups, removeLabel } = resolveMenuState(ctx.groups, target, currentGroupId);

  return (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger>
        <FolderIcon />
        Group
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent className="w-auto min-w-40">
        <DropdownMenuGroup>
          <DropdownMenuItem onClick={() => ctx.createGroupForGroup(groupId)}>
            <PlusIcon />
            New
          </DropdownMenuItem>
        </DropdownMenuGroup>
        {validGroups.length > 0 && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuGroup>
              {validGroups.map((group) => (
                <DropdownMenuItem
                  key={group.id}
                  onClick={() => {
                    if (group.id !== currentGroupId) ctx.nestGroupInGroup(groupId, group.id);
                  }}
                >
                  <span className="flex size-4 shrink-0 items-center justify-center">
                    {currentGroupId === group.id ? <CheckIcon className="size-3.5" /> : null}
                  </span>
                  <span className="truncate">{group.name}</span>
                </DropdownMenuItem>
              ))}
            </DropdownMenuGroup>
          </>
        )}
        {currentGroupId !== null && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuGroup>
              <DropdownMenuItem onClick={() => ctx.nestGroupInGroup(groupId, null)}>
                <FolderMinusIcon />
                {removeLabel}
              </DropdownMenuItem>
            </DropdownMenuGroup>
          </>
        )}
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  );
}

/** Wraps a Volume or Config card with a right-click `Group ▸` context menu when inside the canvas. */
export function ResourceGroupContextMenu({
  member,
  children,
}: {
  member: CanvasGroupMemberRef;
  children: ReactElement;
}) {
  const ctx = useCanvasGroups();
  if (!ctx) return children;

  return (
    <ContextMenu>
      <ContextMenuTrigger render={children} />
      <ContextMenuContent>
        <ContextMenuGroup>
          <GroupContextSubmenu target={{ kind: "node", member }} />
        </ContextMenuGroup>
      </ContextMenuContent>
    </ContextMenu>
  );
}
