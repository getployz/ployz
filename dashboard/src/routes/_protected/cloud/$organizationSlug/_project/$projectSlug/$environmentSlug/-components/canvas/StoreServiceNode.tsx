import { memo, use } from "react";
import { Handle, Position } from "@xyflow/react";
import { useHydrated, useLoaderData, useNavigate, useParams } from "@tanstack/react-router";
import { ArrowUpCircleIcon, LockIcon } from "lucide-react";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { cn } from "#/lib/utils";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO, type EnvironmentRouteParams } from "#/lib/environment-routes";
import { serviceIcon } from "./service-icon";
import { DeployChip, IssuesBadge, STAGED_CLASSES, StatusLine } from "./node-status-view";
import { chipWord, deployChip, issuesLabel, nodeIssues, nodeLabel, notSetLabel, publicDomain, runtimeLine, stagedChip, stagedSurface, statusWord, type ContainerTrouble } from "./node-status";
import { RuntimeLensContext } from "./RuntimeLensProvider";
import { CanvasServiceTrays } from "./VolumeTray";
import { useIsCanvasNodeSelected } from "../useCanvasInspectorSelection";
import type { StoreCanvasService } from "./types";
import { domainsQuery, useCachedStoreView } from "#/modules/config-store/store-view.queries";
import { availableUpdate, useImageStates, useSourceStates } from "#/modules/config-store/store-freshness";
import { useRuntimeService } from "#/providers/runtime-provider";
import { useUnreachableHost } from "#/modules/uptime/uptime.queries";
import { useContainerTrouble } from "./use-container-trouble";
import { usePendingNode } from "./usePendingNode";
import {
  CanvasNodeLink,
  CanvasNodeStoreContext,
  useCanvasNodeDomains,
  useCanvasNodePending,
  useCanvasNodeTrouble,
  useCanvasNodeUnreachable,
  type CanvasNodeStore,
} from "./canvas-node-store";
import { type DomainRow } from "#/modules/config-store/store-view-types";

type StoreServiceCardProps = StoreCanvasService & { selected: boolean; compact?: boolean; className: string };

/**
 * A Config Store Service on the canvas and in its phone list: what runs now on its status line, anything about Deploys
 * in its chip. Opens its drawer; right-click removes it. `compact`: the phone list's two rows.
 */
export function StoreServiceCard(props: StoreServiceCardProps) {
  const nodeStore = use(CanvasNodeStoreContext);
  return nodeStore !== null
    ? <StoreServiceCardFromStore {...props} nodeStore={nodeStore} />
    : <StoreServiceCardStandalone {...props} />;
}

function StoreServiceCardFromStore({ nodeStore, ...props }: StoreServiceCardProps & { nodeStore: CanvasNodeStore }) {
  const { name, leaving } = useCanvasNodePending(nodeStore, "service", props.service.name);
  const domains = useCanvasNodeDomains(nodeStore, props.service.name);
  const unreachable = useCanvasNodeUnreachable(nodeStore, props.service.id);
  const trouble = useCanvasNodeTrouble(nodeStore, props.service.id);
  return (
    <StoreServiceCardView
      {...props}
      params={nodeStore.params}
      navigate={nodeStore.navigate}
      preloadNode={nodeStore.preloadNode}
      name={name}
      leaving={leaving}
      domains={domains}
      unreachable={unreachable}
      trouble={trouble}
    />
  );
}

function StoreServiceCardStandalone(props: StoreServiceCardProps) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const { store, environmentId } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const { name, leaving } = usePendingNode("service", props.service.name);
  const scope = { organizationSlug: params.organizationSlug, environmentId };
  const streamedDataShown = useHydrated();
  const incident = useUnreachableHost(scope, props.service.id);
  const unreachable = streamedDataShown ? incident : null;
  const trouble = useContainerTrouble(scope, props.service.id);
  const domainsView = useCachedStoreView(params.organizationSlug, domainsQuery(store));
  const domains = streamedDataShown && domainsView?.ok ? domainsView.value.domains.filter((domain) => domain.service === props.service.name) : [];
  return (
    <StoreServiceCardView
      {...props}
      params={params}
      navigate={navigate}
      name={name}
      leaving={leaving}
      domains={domains}
      unreachable={unreachable}
      trouble={trouble}
    />
  );
}

function StoreServiceCardView({
  service, changeCount, runtimeIdentity, desiredReplicas, notSet, selected, compact = false, className,
  params, navigate, preloadNode,
  name, leaving, domains, unreachable, trouble,
}: StoreServiceCardProps & {
  params: EnvironmentRouteParams;
  navigate: ReturnType<typeof useNavigate>;
  preloadNode?: (kind: "service" | "resource", nodeId: string) => void;
  name: string;
  leaving: boolean;
  domains: readonly DomainRow[];
  unreachable: string | null;
  trouble: ContainerTrouble | null;
}) {
  const { runtime } = useRuntimeService(runtimeIdentity ?? "");
  const runtimeLens = use(RuntimeLensContext);
  const chip = deployChip(service, changeCount);
  const status = runtimeLine(service, runtime, { lens: runtimeLens, desiredReplicas });
  const surface = stagedSurface(service.change);
  const icon = <Avatar><AvatarFallback>{serviceIcon(service.source)}</AvatarFallback></Avatar>;
  const title = <CardTitle className={cn("truncate", surface && STAGED_CLASSES[surface].name)}>{name}</CardTitle>;
  const domain = publicDomain(domains);
  const subtitle = domain ? <CardDescription className={cn("truncate", domain.live && "text-foreground")}>{domain.hostname}</CardDescription> : null;
  // A Deploy in flight takes the chip, so staged work beside it keeps its own word on the pink card.
  const staged = service.change === null || chip?.kind === "staged" ? null : stagedChip(service.change, changeCount);
  const chips = chip === null && staged === null ? null : <><DeployChip chip={chip} /><DeployChip chip={staged} /></>;
  // Secrets it has no value for: deploys skip them, so the card counts them and opens its variables.
  const unset = notSetLabel(notSet);
  const notSetChip = unset === undefined ? null : (
    <span role="link" className="flex shrink-0 items-center gap-1 text-xs text-warning hover:underline"
      onClick={(event) => {
        event.preventDefault();
        event.stopPropagation();
        void navigate({ to: ENVIRONMENT_SERVICE_ROUTE_TO, params: { ...params, serviceId: service.id }, search: { tab: "variables" }, resetScroll: false });
      }}>
      <LockIcon className="size-3" />{unset}
    </span>
  );

  const { store } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const sources = useSourceStates(params.organizationSlug, store);
  const images = useImageStates(params.organizationSlug, store);
  const update = chip === null && availableUpdate(sources.get(service.id), images.get(service.id)) !== null;
  const issues = nodeIssues(status, domains, { unreachable, trouble });
  const label = nodeLabel(name, domain?.hostname, chipWord(chip), chipWord(staged), statusWord(status), issues.length > 0 ? issuesLabel(issues) : null, unset);
  const statusLine = (lineClassName?: string) => (
    <StatusLine status={status} className={lineClassName}>
      {issues.length > 0 ? <IssuesBadge issues={issues} serviceId={service.id} params={params} navigate={navigate} /> : null}
      {update ? (
        <span className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground" title="Update available">
          <ArrowUpCircleIcon className="size-3" /><span className={cn(compact && "sr-only")}>Update available</span>
        </span>
      ) : null}
    </StatusLine>
  );

  return (
    <CanvasNodeLink
      kind="service"
      nodeId={service.id}
      selected={selected}
      params={params}
      navigate={navigate}
      preloadNode={preloadNode}
      aria-label={label}
      className={cn("relative z-10 select-none rounded-xl", className)}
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
            {chips === null ? null : <div className="flex flex-wrap gap-1">{chips}</div>}
          </CardHeader>
          <CardContent className="flex items-center justify-between gap-2">{statusLine()}{notSetChip}</CardContent>
        </>}
      </Card>
    </CanvasNodeLink>
  );
}

export const StoreServiceNode = memo(function StoreServiceNode({ data }: { data: StoreCanvasService }) {
  const selected = useIsCanvasNodeSelected(data.service.id);
  const hasTrays = data.trays.length > 0 || data.configTrays.length > 0;
  return (
    <>
      <Handle type="target" position={Position.Bottom} isConnectable={false} className="opacity-0" />
      <Handle type="source" position={Position.Top} isConnectable={false} className="opacity-0" />
      <StoreServiceCard {...data} selected={selected} className="block h-36 w-72" />
      {hasTrays ? <CanvasServiceTrays trays={data.trays} configTrays={data.configTrays} /> : null}
    </>
  );
});
