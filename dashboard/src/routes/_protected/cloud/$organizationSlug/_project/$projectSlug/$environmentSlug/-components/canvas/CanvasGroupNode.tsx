import { memo, useEffect, useRef, useState } from "react";
import { Handle, Position } from "@xyflow/react";
import {
  CheckIcon,
  EyeIcon,
  EyeOffIcon,
  FolderIcon,
  FolderOpenIcon,
  HardDriveIcon,
  LayersIcon,
  MoreVerticalIcon,
  PencilIcon,
  Trash2Icon,
} from "lucide-react";
import { Button } from "#/components/ui/button";
import { Card, CardAction, CardContent, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Input } from "#/components/ui/input";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { cn } from "#/lib/utils";
import { canvasGroupColors, type CanvasGroupColor } from "#/modules/canvas/canvas-groups";
import { useCanvasGroups } from "./CanvasGroupsContext";
import { resolveCanvasGroupColor } from "./group-layout";
import { GroupDropdownSubmenu } from "./GroupSubmenu";
import { serviceIcon } from "./service-icon";
import type { CanvasGroupChildPreview, CanvasGroupNodeData } from "./types";
import { useIsDropTargetGroup } from "./canvas-node-store";

const EXPANDED_TINTS = {
  neutral: "border-border bg-secondary/70",
  blue: "border-chart-1/35 bg-chart-1/10",
  green: "border-chart-3/35 bg-chart-3/10",
  amber: "border-chart-4/35 bg-chart-4/10",
  purple: "border-chart-6/35 bg-chart-6/10",
} satisfies Record<CanvasGroupColor, string>;

const COLOR_SWATCHES = {
  neutral: { label: "Neutral", dotClass: "bg-muted-foreground/50" },
  blue: { label: "Blue", dotClass: "bg-chart-1" },
  green: { label: "Green", dotClass: "bg-chart-3" },
  amber: { label: "Amber", dotClass: "bg-chart-4" },
  purple: { label: "Purple", dotClass: "bg-chart-6" },
} satisfies Record<CanvasGroupColor, { label: string; dotClass: string }>;

function rolledUpSummary(serviceCount: number, resourceCount: number): string {
  const parts: string[] = [];
  if (serviceCount > 0) parts.push(`${serviceCount} ${serviceCount === 1 ? "service" : "services"}`);
  if (resourceCount > 0) parts.push(`${resourceCount} ${resourceCount === 1 ? "resource" : "resources"}`);
  return parts.length > 0 ? parts.join(", ") : "Empty";
}

function ChildPreviewIcon({ child }: { child: CanvasGroupChildPreview }) {
  switch (child.kind) {
    case "service":
      return serviceIcon(child.source);
    case "volume":
      return <HardDriveIcon className="size-3.5 text-muted-foreground" />;
    case "config":
      return <FolderIcon className="size-3.5 text-muted-foreground" />;
    case "group":
      return <LayersIcon className="size-3.5 text-muted-foreground" />;
  }
}

function GroupTitleEditor({
  name,
  editing,
  onStartEdit,
  onCommit,
  onCancel,
  className,
}: {
  name: string;
  editing: boolean;
  onStartEdit: () => void;
  onCommit: (nextName: string) => void;
  onCancel: () => void;
  className?: string;
}) {
  const [draft, setDraft] = useState(name);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!editing) return;
    setDraft(name);
    const frame = requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
    return () => cancelAnimationFrame(frame);
  }, [editing, name]);

  if (editing) {
    const commit = () => {
      const trimmed = draft.trim();
      if (trimmed.length > 0 && trimmed !== name) onCommit(trimmed);
      else onCancel();
    };
    return (
      <Input
        ref={inputRef}
        type="text"
        value={draft}
        maxLength={80}
        aria-label="Group name"
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            commit();
          } else if (event.key === "Escape") {
            event.preventDefault();
            setDraft(name);
            onCancel();
          }
        }}
        className={cn("nodrag nopan flex-1 bg-background", className)}
      />
    );
  }

  return (
    <span
      onDoubleClick={(event) => {
        event.stopPropagation();
        onStartEdit();
      }}
      title={name}
      className={cn("min-w-0 flex-1 truncate text-sm font-medium text-foreground", className)}
    >
      {name}
    </span>
  );
}

function GroupActionsMenu({
  groupId,
  color,
  collapsed,
  onRename,
}: {
  groupId: string;
  color: CanvasGroupColor;
  collapsed: boolean;
  onRename: () => void;
}) {
  const ctx = useCanvasGroups();
  if (!ctx) return null;

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            type="button"
            variant="ghost"
            size="icon-xs"
            className="nodrag nopan"
            aria-label="Group actions"
          />
        }
      >
        <MoreVerticalIcon />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-auto min-w-44">
        <DropdownMenuGroup>
          <DropdownMenuItem onClick={onRename}>
            <PencilIcon />
            Rename
          </DropdownMenuItem>
          <DropdownMenuItem onClick={() => ctx.toggleGroupCollapsed(groupId)}>
            {collapsed ? <EyeIcon /> : <EyeOffIcon />}
            {collapsed ? "Show contents" : "Hide contents"}
          </DropdownMenuItem>
          <DropdownMenuItem onClick={() => ctx.enterGroup(groupId)}>
            <FolderOpenIcon />
            Open group
          </DropdownMenuItem>
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuLabel>Colour</DropdownMenuLabel>
          <div className="flex items-center gap-1.5 px-1.5 py-1">
            {canvasGroupColors.map((swatch) => {
              const selected = color === swatch;
              return (
                <button
                  key={swatch}
                  type="button"
                  aria-label={`Set colour to ${COLOR_SWATCHES[swatch].label.toLowerCase()}`}
                  aria-pressed={selected}
                  onClick={() => ctx.setGroupColor(groupId, swatch)}
                  className={cn(
                    "flex size-5 items-center justify-center rounded-full border border-border outline-none transition focus-visible:ring-2 focus-visible:ring-ring",
                    COLOR_SWATCHES[swatch].dotClass,
                    selected && "ring-2 ring-ring ring-offset-1 ring-offset-popover",
                  )}
                >
                  {selected ? <CheckIcon className="size-3 text-background" /> : null}
                </button>
              );
            })}
          </div>
          <GroupDropdownSubmenu groupId={groupId} />
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuItem variant="destructive" onClick={() => ctx.removeGroup(groupId)}>
            <Trash2Icon />
            Remove group
          </DropdownMenuItem>
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export const CanvasGroupNode = memo(function CanvasGroupNode({ data }: { data: CanvasGroupNodeData }) {
  const ctx = useCanvasGroups();
  const { group, directChildren, serviceCount, resourceCount, stagedCount, isEditingName } = data;
  const liveDropTarget = useIsDropTargetGroup(group.id);
  const isDropTarget = liveDropTarget || data.isDropTarget;
  const color = resolveCanvasGroupColor(group.color);

  const startEdit = () => ctx?.setEditingGroupId(group.id);
  const commitEdit = (nextName: string) => {
    ctx?.renameGroup(group.id, nextName);
    ctx?.setEditingGroupId(null);
  };
  const cancelEdit = () => ctx?.setEditingGroupId(null);

  if (group.collapsed) {
    const previewItems = directChildren.slice(0, 4);
    const overflowCount = Math.max(0, directChildren.length - previewItems.length);
    return (
      <>
        <Handle type="target" position={Position.Bottom} isConnectable={false} className="opacity-0" />
        <Handle type="source" position={Position.Top} isConnectable={false} className="opacity-0" />
        <div
          data-canvas-group={group.id}
          data-collapsed="true"
          className={cn("h-full w-72 rounded-xl", isDropTarget && "ring-2 ring-info/30")}
        >
          <Card size="sm" className={cn("h-full justify-between", isDropTarget && "ring-2 ring-info")}>
            <CardHeader>
              <div className="flex min-w-0 items-center gap-2">
                <span className="relative flex size-5 shrink-0 items-center justify-center text-muted-foreground">
                  <FolderIcon className="size-4" />
                  {color !== "neutral" && (
                    <span className={cn("absolute -right-0.5 -bottom-0.5 size-2 rounded-full", COLOR_SWATCHES[color].dotClass)} />
                  )}
                </span>
                {isEditingName ? (
                  <GroupTitleEditor
                    name={group.name}
                    editing
                    onStartEdit={startEdit}
                    onCommit={commitEdit}
                    onCancel={cancelEdit}
                  />
                ) : (
                  <CardTitle
                    onDoubleClick={(event) => {
                      event.stopPropagation();
                      startEdit();
                    }}
                    className="min-w-0 truncate"
                  >
                    {group.name}
                  </CardTitle>
                )}
              </div>
              <CardAction>
                <GroupActionsMenu
                  groupId={group.id}
                  color={color}
                  collapsed
                  onRename={startEdit}
                />
              </CardAction>
            </CardHeader>
            <CardContent>
              <div
                onDoubleClick={(event) => {
                  event.stopPropagation();
                  ctx?.enterGroup(group.id);
                }}
                className="flex min-h-10 items-center gap-1.5 rounded-lg border border-border bg-secondary/70 px-2.5 py-2"
              >
                {previewItems.length === 0 ? (
                  <span className="text-xs text-muted-foreground">No items in group</span>
                ) : (
                  <>
                    {previewItems.map((child) => (
                      <span
                        key={`${child.kind}:${child.id}`}
                        title={child.name}
                        className="flex size-6 shrink-0 items-center justify-center rounded-md border border-border bg-card [&_svg]:size-3.5"
                      >
                        <ChildPreviewIcon child={child} />
                      </span>
                    ))}
                    {overflowCount > 0 && (
                      <span className="text-xs font-medium text-muted-foreground">+{overflowCount}</span>
                    )}
                  </>
                )}
              </div>
            </CardContent>
            <CardFooter className="justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
                <span className="truncate">{rolledUpSummary(serviceCount, resourceCount)}</span>
                {stagedCount > 0 && (
                  <span className="shrink-0 text-xs font-medium text-changed-deep">{stagedCount} staged</span>
                )}
              </div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="nodrag nopan"
                onClick={() => ctx?.enterGroup(group.id)}
              >
                View
              </Button>
            </CardFooter>
          </Card>
        </div>
      </>
    );
  }

  return (
    <div
      data-canvas-group={group.id}
      data-collapsed="false"
      className={cn(
        "flex h-full w-full flex-col rounded-xl border transition-colors",
        EXPANDED_TINTS[color],
        isDropTarget && "border-info ring-2 ring-info/30",
      )}
    >
      <div className="flex h-12 shrink-0 items-center gap-2 px-3">
        <FolderIcon className="size-4 shrink-0 text-muted-foreground" />
        <GroupTitleEditor
          name={group.name}
          editing={isEditingName}
          onStartEdit={startEdit}
          onCommit={commitEdit}
          onCancel={cancelEdit}
        />
        <GroupActionsMenu
          groupId={group.id}
          color={color}
          collapsed={false}
          onRename={startEdit}
        />
      </div>
      {directChildren.length === 0 && (
        <div className="flex flex-1 items-center justify-center px-4 pb-4 text-xs text-muted-foreground">
          Drag services here
        </div>
      )}
    </div>
  );
});
