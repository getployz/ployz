import { type ReactNode, useCallback, useMemo } from "react";
import { CanvasInspectorOverlay } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorOverlay";
import { Skeleton } from "#/components/ui/skeleton";
import { toErrorMessage } from "#/lib/error-message";
import { canvasServices } from "../environment-model";
import { useFleet, useLiveNamespace, useStaging } from "../live-cluster-provider";
import { useDeploy } from "../use-deploy";
import { AddFromGithub } from "./add-from-github";
import { AddService } from "./add-service";
import { AddTemplate } from "./add-template";
import { DeployBar } from "./deploy-bar";
import { DeployDetails } from "./deploy-details";
import { EnvironmentCanvas } from "./environment-canvas";

/** A Server's name as the Servers list it, by its Machine ID. */
export function useServerName() {
  const fleet = useFleet();
  return useCallback((id: string) => fleet?.servers.find((server) => server.id === id)?.name ?? id.slice(0, 12), [fleet]);
}

/** Each Service the canvas draws: read from the Servers, with what is staged on it. `null` until the first read. */
export function useEnvironmentServices(namespace: string) {
  const live = useLiveNamespace(namespace);
  const { patch, sources } = useStaging(namespace);
  const serverName = useServerName();
  return useMemo(() => live.data === undefined ? null : canvasServices(live.data, patch, serverName, sources), [live.data, patch, serverName, sources]);
}

/** The Environment as this browser reads it from the Servers, with the inbox's staged changes on top. */
export function LiveEnvironment({ namespace, children }: { namespace: string; children: ReactNode }) {
  const live = useLiveNamespace(namespace);
  const services = useEnvironmentServices(namespace);
  const serverName = useServerName();
  const deploy = useDeploy(namespace, live.data);
  if (live.isError) {
    return <p role="alert" className="p-6 text-sm text-destructive">{toErrorMessage(live.error, "Your servers couldn't be read.")}</p>;
  }
  if (live.data === undefined || services === null) {
    return <div className="flex h-full items-center justify-center"><Skeleton className="h-24 w-64" /></div>;
  }
  return (
    <CanvasInspectorOverlay selection={deploy.detailsOpen ? { key: "details", nodeId: "details" } : undefined} canvas={
      <div className="canvas-graph" inert={deploy.detailsOpen}>
        {!live.data.complete ? (
          <p className="absolute inset-x-0 top-2 z-10 mx-auto w-fit rounded-md border bg-background px-3 py-1 text-sm text-warning">
            {live.data.unanswered.map((server) => `${server.name} didn't answer: ${server.problem}`).join(" ")}
          </p>
        ) : null}
        <div className="absolute top-3 left-3 z-10 flex flex-wrap gap-2">
          <AddService namespace={namespace} taken={new Set(services.map((service) => service.name))} />
          <AddFromGithub namespace={namespace} taken={new Set(services.map((service) => service.name))} />
          <AddTemplate namespace={namespace} live={live.data} taken={new Set(services.map((service) => service.name))} onMake={deploy.start} />
        </div>
        {services.length === 0 && live.data.volumes.length === 0
          ? <p className="flex h-full items-center justify-center text-sm text-muted-foreground">Nothing runs here yet.</p>
          : <EnvironmentCanvas services={services} volumes={live.data.volumes} serverName={serverName} />}
        <DeployBar namespace={namespace} deploy={deploy} />
      </div>
    }>
      {deploy.detailsOpen ? <DeployDetails key={deploy.looks} namespace={namespace} deploy={deploy} /> : children}
    </CanvasInspectorOverlay>
  );
}
