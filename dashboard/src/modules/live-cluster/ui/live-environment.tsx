import { type ReactNode, useMemo } from "react";
import { CanvasInspectorOverlay } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorOverlay";
import { toErrorMessage } from "#/lib/error-message";
import { canvasServices } from "../environment-model";
import { useLiveNamespace, useServerName } from "../live-cluster-provider";
import { DeployContext } from "../deploy-context";
import { useDeploy } from "../use-deploy";
import { useStaging } from "../use-staging";
import { AddFromGithub } from "./add-from-github";
import { AddService } from "./add-service";
import { AddTemplate } from "./add-template";
import { CanvasPending } from "./canvas-pending";
import { DeployBar } from "./deploy-bar";
import { DeployDetails } from "./deploy-details";
import { EnvironmentCanvas } from "./environment-canvas";

/** Each Service the canvas draws: read from the Servers, with what is staged on it. `null` until the first read. */
export function useEnvironmentServices(namespace: string) {
  const live = useLiveNamespace(namespace);
  const { patch, sources, builds } = useStaging(namespace);
  const serverName = useServerName();
  return useMemo(() => live.data === undefined ? null : canvasServices(live.data, patch, serverName, sources, builds), [live.data, patch, serverName, sources, builds]);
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
  if (live.data === undefined || services === null) return <CanvasPending />;
  return (
    <CanvasInspectorOverlay selection={deploy.detailsOpen ? { key: "details", nodeId: "details" } : undefined} canvas={
      <div className="canvas-graph" inert={deploy.detailsOpen}>
        {!live.data.complete ? (
          <p className="absolute inset-x-0 top-2 z-10 mx-auto w-fit rounded-md border bg-background px-3 py-1 text-sm text-warning">
            {live.data.unanswered.map((server) => server.problem === null ? `Still connecting to ${server.name}.` : `${server.name} didn't answer: ${server.problem}`).join(" ")}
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
      {deploy.detailsOpen ? <DeployDetails key={deploy.looks} namespace={namespace} deploy={deploy} /> : <DeployContext value={deploy}>{children}</DeployContext>}
    </CanvasInspectorOverlay>
  );
}
