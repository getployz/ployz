import { useState } from "react";
import { EllipsisVerticalIcon } from "lucide-react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { Alert, AlertAction, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuGroup, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import { Spinner } from "#/components/ui/spinner";
import { plural } from "#/lib/plural";
import type { ServiceAct } from "#/modules/service-act/service-act.hooks";
import type { ServiceMove } from "#/modules/service-move/service-move.hooks";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { MoveServiceDialog } from "./MoveServiceDialog";
import type { StoreService } from "./StoreServiceDrawer";
import { useServiceRuntime } from "./useServiceRuntime";

/** `asks`: the Environment is Protected and you can't protect it, so a restart or stop asks an owner or admin first. */
export function ServiceActions({ state, namespace, act, move, environmentId, asks }: {
  state: StoreService;
  namespace: string | null;
  act: ServiceAct;
  move: ServiceMove;
  environmentId: string;
  asks: boolean;
}) {
  const [confirming, setConfirming] = useState(false);
  const [moving, setMoving] = useState(false);
  const containers = useServiceRuntime(state, namespace)?.containers ?? [];
  const { machines } = useRuntimeLens(state.organizationSlug);
  const { name } = state.service;
  if (containers.length === 0) return null;
  const stopped = !containers.some((container) => container.runtime?.state === "running");
  const runningOnIds = [...new Set(containers.map((container) => container.machineId))];
  const runningOn = runningOnIds.map((id) => ({ id, name: machines.find((machine) => machine.id === id)?.name ?? id }));
  const servers = runningOnIds.length;
  const badge = act.badge ?? move.badge;

  return (
    <>
      {badge !== null ? (
        <Badge variant="outline"><Spinner data-icon="inline-start" />{badge}</Badge>
      ) : stopped ? (
        <Button size="sm" onClick={() => act.act("start")}>Start</Button>
      ) : null}
      <DropdownMenu>
        <DropdownMenuTrigger render={<Button variant="ghost" size="icon" aria-label={`${name} actions`} title="Actions" disabled={badge !== null} />}>
          <EllipsisVerticalIcon />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuGroup>
            {stopped
              ? <DropdownMenuItem onClick={() => act.act("start")}>Start</DropdownMenuItem>
              : <DropdownMenuItem onClick={() => act.act("restart")}>{asks ? "Request restart" : "Restart"}</DropdownMenuItem>}
            <DropdownMenuItem disabled={stopped} onClick={() => setMoving(true)}>Move to server…</DropdownMenuItem>
          </DropdownMenuGroup>
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuItem variant="destructive" disabled={stopped} onClick={() => setConfirming(true)}>{asks ? "Request stop" : "Stop"}</DropdownMenuItem>
          </DropdownMenuGroup>
        </DropdownMenuContent>
      </DropdownMenu>
      {moving ? (
        <MoveServiceDialog subject={{ organizationSlug: state.organizationSlug, environmentId, service: name }} runningOn={runningOn}
          open={moving} onOpenChange={setMoving} onMove={move.move} />
      ) : null}
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={`Stop ${name}?`}
        description={`${containers.length === 1 ? "Its container stops" : `All ${plural(containers.length, "container")} stop`} on ${servers === 1 ? "its server" : "every server"} until you start it or deploy.${asks ? " An owner or admin approves it first." : ""}`}
        actionLabel={asks ? "Request stop" : "Stop"}
        variant="destructive"
        onConfirm={() => {
          setConfirming(false);
          act.act("stop");
        }}
      />
    </>
  );
}

export function ServiceMoveAlert({ move }: { move: ServiceMove }) {
  if (move.alert === null) return null;
  return (
    <Alert variant="destructive" className="mt-3">
      <AlertTitle>{move.alert.title}</AlertTitle>
      <AlertDescription>{move.alert.description}</AlertDescription>
    </Alert>
  );
}

export function ServiceActAlert({ act }: { act: ServiceAct }) {
  if (act.alert === null) return null;
  const { title, description, retry } = act.alert;
  return (
    <Alert variant="destructive" className="mt-3">
      <AlertTitle>{title}</AlertTitle>
      <AlertDescription>{description}</AlertDescription>
      {retry !== null && (
        <AlertAction>
          <Button variant="outline" size="sm" onClick={() => act.act(retry)}>Retry</Button>
        </AlertAction>
      )}
    </Alert>
  );
}
