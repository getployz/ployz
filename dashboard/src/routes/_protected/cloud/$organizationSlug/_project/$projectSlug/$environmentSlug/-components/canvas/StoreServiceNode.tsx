import { use, useId } from "react";
import { Handle, Position } from "@xyflow/react";
import { Link, useHydrated, useLoaderData, useNavigate, useParams } from "@tanstack/react-router";
import { LockIcon } from "lucide-react";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { cn } from "#/lib/utils";
import { useRemoveStoreService } from "../../_canvas/services/$serviceId/-components/useRemoveStoreService";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO } from "#/lib/environment-routes";
import { ServiceContextMenu } from "./ServiceContextMenu";
import { serviceIcon } from "./service-icon";
import { DeployChip, IssuesBadge, STAGED_CLASSES, StatusLine } from "./node-status-view";
import { chipWord, deployChip, issuesLabel, nodeIssues, nodeLabel, notSetLabel, publicDomain, runtimeLine, stagedChip, stagedSurface, statusWord } from "./node-status";
import { RuntimeLensContext } from "./RuntimeLensProvider";
import { ServiceTrays } from "./VolumeTray";
import { useCanvasInspectorSelection } from "../useCanvasInspectorSelection";
import type { StoreCanvasService } from "./types";
import { domainsQuery, useCachedStoreView } from "#/modules/config-store/store-view.queries";
import { useRuntimeService } from "#/providers/runtime-provider";
import { useUnreachableHost } from "#/modules/uptime/uptime.queries";
import { useContainerTrouble } from "./use-container-trouble";
import { usePendingNode } from "./usePendingNode";

/**
 * A Config Store Service on the canvas and in its phone list: what runs now on its status line, anything about Deploys
 * in its chip. Opens its drawer; right-click removes it. `compact`: the phone list's two rows.
 */
export function StoreServiceCard({ service, changeCount, runtimeIdentity, desiredReplicas, notSet, selected, compact = false, className }:
  StoreCanvasService & { selected: boolean; compact?: boolean; className: string }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { store, environmentId } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const remove = useRemoveStoreService(store, service);
  const { runtime } = useRuntimeService(runtimeIdentity ?? "");
  const runtimeLens = use(RuntimeLensContext);
  const { name, leaving } = usePendingNode("service", service.name);
  const chip = deployChip(service, changeCount);
  const status = runtimeLine(service, runtime, { lens: runtimeLens, desiredReplicas });
  const scope = { organizationSlug: params.organizationSlug, environmentId };
  // Uptime and domains land after the server rendered this card, so the render that hydrates it shows neither.
  const hydrated = useHydrated();
  const incident = useUnreachableHost(scope, service.id);
  const unreachable = hydrated ? incident : null;
  const trouble = useContainerTrouble(scope, service.name);
  const surface = stagedSurface(service.change);
  const icon = <Avatar><AvatarFallback>{serviceIcon(service.source)}</AvatarFallback></Avatar>;
  const title = <CardTitle className={cn("truncate", surface && STAGED_CLASSES[surface].name)}>{name}</CardTitle>;
  const domainsView = useCachedStoreView(params.organizationSlug, domainsQuery(store));
  const domains = hydrated && domainsView?.ok ? domainsView.value.domains.filter((domain) => domain.service === service.name) : [];
  const domain = publicDomain(domains);
  const subtitle = domain ? <CardDescription className={cn("truncate", domain.live && "text-foreground")}>{domain.hostname}</CardDescription> : null;
  // A Deploy in flight takes the chip, so staged work beside it keeps its own word on the pink card.
  const staged = service.change === null || chip?.kind === "staged" ? null : stagedChip(service.change, changeCount);
  const chips = chip === null && staged === null ? null : <><DeployChip chip={chip} /><DeployChip chip={staged} /></>;
  const navigate = useNavigate();
  // Secrets it has no value for: deploys skip them, so the card counts them and opens its variables.
  const unset = notSetLabel(notSet);
  const notSetChip = unset === undefined ? null : (
    <span role="link" className="flex shrink-0 items-center gap-1 text-xs text-warning hover:underline"
      onClick={(event) => {
        event.preventDefault();
        event.stopPropagation();
        void navigate({ to: ENVIRONMENT_SERVICE_ROUTE_TO, params: { ...params, serviceId: service.id }, search: { tab: "variables" } });
      }}>
      <LockIcon className="size-3" />{unset}
    </span>
  );

  const labelId = useId();
  const issues = nodeIssues(status, domains, { unreachable, trouble });
  const statusLine = (lineClassName?: string) => <>
    <span id={labelId} hidden>
      {nodeLabel(name, domain?.hostname, chipWord(chip), chipWord(staged), statusWord(status), issues.length > 0 ? issuesLabel(issues) : null, unset)}
    </span>
    <StatusLine status={status} className={lineClassName}><IssuesBadge issues={issues} serviceId={service.id} /></StatusLine>
  </>;

  return (
    <ServiceContextMenu serviceId={service.id} onDelete={remove}>
      <Link
        to={ENVIRONMENT_SERVICE_ROUTE_TO}
        params={{ ...params, serviceId: service.id }}
        search={(prev) => ({ ...prev, tab: selected ? prev.tab : undefined })}
        data-canvas-node={service.id}
        aria-labelledby={labelId}
        aria-current={selected ? "page" : undefined}
        draggable={false}
        className={cn("relative z-10 rounded-xl", className)}
      >
        <Card size={compact ? "sm" : "node"} state={surface}
          className={cn("h-full justify-between", leaving && "opacity-40")} data-leaving={leaving || undefined} data-selected={selected} data-down={status.down}>
          {compact ? (
            <CardContent className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3">
              <div className="row-span-2">{icon}</div>
              {title}
              <div className="flex flex-col items-end gap-1 justify-self-end">{chips}</div>
              <div className="min-w-0">{subtitle}</div>
              {statusLine("justify-self-end")}
            </CardContent>
          ) : <>
            <CardHeader>
              <div className="flex items-start gap-3">
                {icon}
                <div className="min-w-0 flex-1 overflow-hidden">{title}{subtitle}</div>
              </div>
              {/* A row of their own, so a running Deploy's clock never squeezes a long name. */}
              {chips === null ? null : <div className="flex flex-wrap gap-1">{chips}</div>}
            </CardHeader>
            <CardContent className="flex items-center justify-between gap-2">{statusLine()}{notSetChip}</CardContent>
          </>}
        </Card>
      </Link>
    </ServiceContextMenu>
  );
}

export function StoreServiceNode({ data }: { data: StoreCanvasService }) {
  const { selectedNodeId } = useCanvasInspectorSelection();
  return (
    <>
      <Handle type="target" position={Position.Bottom} isConnectable={false} className="opacity-0" />
      <Handle type="source" position={Position.Top} isConnectable={false} className="opacity-0" />
      <StoreServiceCard {...data} selected={selectedNodeId === data.service.id} className="block h-36 w-72" />
      <ServiceTrays trays={data.trays} configTrays={data.configTrays} selectedNodeId={selectedNodeId} />
    </>
  );
}
