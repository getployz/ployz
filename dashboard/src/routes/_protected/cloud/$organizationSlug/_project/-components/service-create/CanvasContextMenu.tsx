import type { ComponentProps } from "react";
import { ContextMenuGroup, ContextMenuItem } from "#/components/ui/context-menu";
import { NodeContextMenu } from "../../$projectSlug/$environmentSlug/-components/canvas/NodeContextMenu";
import { SERVICE_CREATE_MENU_ITEMS } from "./create-menu-items";
import type { CreateMenuItem } from "./create-menu-items";
import type { CreatePanel } from "./create-menu-items";

function getActionForItem(
  { id, panel }: CreateMenuItem,
  actions: {
    onCreateFromPanel: (panel: CreatePanel) => void;
    onCreateBlank: () => void;
    onCreateVolume: () => void;
    onCreateConfig: () => void;
  },
) {
  if (panel) {
    return () => actions.onCreateFromPanel(panel);
  }
  if (id === "empty-service") {
    return actions.onCreateBlank;
  }
  if (id === "volume") {
    return actions.onCreateVolume;
  }
  if (id === "config") {
    return actions.onCreateConfig;
  }

  return undefined;
}

export function CanvasContextMenu({
  nodes,
  children,
  onCreateFromPanel,
  onCreateBlank,
  onCreateVolume,
  onCreateConfig,
}: {
  nodes: ComponentProps<typeof NodeContextMenu>["nodes"];
  children: React.ReactNode;
  onCreateFromPanel: (panel: CreatePanel) => void;
  onCreateBlank: () => void;
  onCreateVolume: () => void;
  onCreateConfig: () => void;
}) {
  const create = (
    <ContextMenuGroup>
      {SERVICE_CREATE_MENU_ITEMS.map((item) => (
        <ContextMenuItem
          key={item.id}
          onClick={getActionForItem(item, {
            onCreateFromPanel,
            onCreateBlank,
            onCreateVolume,
            onCreateConfig,
          })}
        >
          <item.icon />
          {item.label}
        </ContextMenuItem>
      ))}
    </ContextMenuGroup>
  );
  return <NodeContextMenu nodes={nodes} fallback={{ items: create, style: { width: 220 } }} className="h-full w-full">{children}</NodeContextMenu>;
}
