import { useState, type CSSProperties, type ReactNode } from "react";
import type { ServiceListing } from "@ployz/sdk";
import { Link, useLoaderData, useParams } from "@tanstack/react-router";
import { BracesIcon, SettingsIcon, Trash2Icon } from "lucide-react";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuGroup,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "#/components/ui/context-menu";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO } from "#/lib/environment-routes";
import { useRemoveStoreService } from "../../_canvas/services/$serviceId/-components/useRemoveStoreService";
import { useCanvasGroups, type CanvasGroupsContextValue } from "./CanvasGroupsContext";
import { GroupContextSubmenu } from "./GroupSubmenu";
import type { StoreCanvas } from "./types";

type Nodes = Pick<StoreCanvas, "services" | "unmountedVolumes" | "unmountedConfigs">;
type Shown = { items: ReactNode; style?: CSSProperties };

const tabs = [
  { tab: "settings", label: "View settings", icon: SettingsIcon },
  { tab: "variables", label: "View variables", icon: BracesIcon },
] as const;

/**
 * One right-click menu for every card inside it: the menu of the card the click landed on, else `fallback`, else none.
 */
export function NodeContextMenu({ nodes, fallback = null, className, children }: {
  nodes: Nodes;
  fallback?: Shown | null;
  className?: string;
  children: ReactNode;
}) {
  const groups = useCanvasGroups();
  const [shown, setShown] = useState<Shown | null>(null);
  return (
    <ContextMenu onOpenChange={(open, details) => {
      if (!open) return;
      const next = nodeMenu(details.event.target, nodes, groups) ?? fallback;
      if (next === null) details.cancel();
      else setShown(next);
    }}>
      <ContextMenuTrigger className={className}>{children}</ContextMenuTrigger>
      <ContextMenuContent style={shown?.style}>{shown?.items}</ContextMenuContent>
    </ContextMenu>
  );
}

function nodeMenu(target: EventTarget | null, nodes: Nodes, groups: CanvasGroupsContextValue | null): Shown | null {
  const id = target instanceof Element ? target.closest("[data-canvas-node]")?.getAttribute("data-canvas-node") ?? null : null;
  if (id === null) return null;
  const service = nodes.services.find((node) => node.service.id === id)?.service;
  if (service !== undefined) return { items: <ServiceMenuItems service={service} /> };
  if (groups === null) return null;
  const resourceType = nodes.unmountedVolumes.some((volume) => volume.id === id) ? "volume"
    : nodes.unmountedConfigs.some((config) => config.id === id) ? "config" : null;
  if (resourceType === null) return null;
  return {
    items: <ContextMenuGroup><GroupContextSubmenu target={{ kind: "node", member: { resourceType, resourceId: id } }} /></ContextMenuGroup>,
  };
}

function ServiceMenuItems({ service }: { service: ServiceListing }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const remove = useRemoveStoreService(store, service);
  const groups = useCanvasGroups();
  return <>
    <ContextMenuGroup>
      {tabs.map(({ tab, label, icon: Icon }) => (
        <ContextMenuItem
          key={tab}
          render={
            <Link
              to={ENVIRONMENT_SERVICE_ROUTE_TO}
              params={{ ...params, serviceId: service.id }}
              search={(prev) => ({ ...prev, tab })}
            />
          }
        >
          <Icon />
          {label}
        </ContextMenuItem>
      ))}
    </ContextMenuGroup>
    {groups !== null && (
      <>
        <ContextMenuSeparator />
        <ContextMenuGroup>
          <GroupContextSubmenu target={{ kind: "node", member: { resourceType: "service", resourceId: service.id } }} />
        </ContextMenuGroup>
      </>
    )}
    <ContextMenuSeparator />
    <ContextMenuGroup>
      <ContextMenuItem variant="destructive" onClick={remove}>
        <Trash2Icon />
        Delete service
      </ContextMenuItem>
    </ContextMenuGroup>
  </>;
}
