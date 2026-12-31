import type { PatchEdit, ResolvedServiceSpec } from "@ployz/sdk";
import { editsTo } from "@ployz/sdk/config";
import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { toast } from "sonner";
import { getDashboardDestination } from "#/components/shell/dashboard-navigation-model";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { toErrorMessage } from "#/lib/error-message";
import { canvasServices, type CanvasService } from "../environment-model";
import type { Fleet } from "../live-cluster";
import { useLiveNamespace, useServerName } from "../live-cluster-provider";
import { useStaging } from "../use-staging";
import { EnvironmentDeployOnPush } from "./deploy-on-push";
import { HistoryPending } from "./history-pending";
import { deployHistoryQuery, serviceVersionsQuery } from "../live-cluster.queries";
import { type KeptVersion, versionAt, versionName } from "../service-versions";

type Place = { readonly organizationSlug: string; readonly projectSlug: string; readonly environmentSlug: string };

const OUTCOMES = { started: "Started", unhealthy: "Unhealthy", refused: "Refused", failed: "Failed" } as const;

const when = (millis: number) => new Date(millis).toLocaleString();

/** Whether `running` is what `version` runs, so a rollback to it would change nothing. */
function isRunning(running: ResolvedServiceSpec, version: KeptVersion) {
  try {
    return editsTo(running, version.spec).length === 0;
  } catch {
    return false;
  }
}

/**
 * Each Service's history as its Servers keep it: the versions they kept, newest first, and every copy they made and how it
 * ended. Rolling back stages the change from what runs to a kept version, which a Deploy signs like any other.
 */
export function HistoryPage({ namespace, place }: { namespace: string; place: Place }) {
  const live = useLiveNamespace(namespace);
  const { patch } = useStaging(namespace);
  const serverName = useServerName();
  if (live.data === undefined) return <HistoryPending />;
  const services = canvasServices(live.data, patch, serverName).filter((service) => !service.isNew);
  return (
    <div className="flex flex-col gap-8">
      <EnvironmentDeployOnPush namespace={namespace} />
      {services.length === 0 ? <p className="text-sm text-muted-foreground">Nothing runs here yet.</p> : null}
      {services.map((service) => <ServiceHistory key={service.key} namespace={namespace} place={place} service={service} fleet={live.data.fleet} />)}
    </div>
  );
}

function ServiceHistory({ namespace, place, service, fleet }: { namespace: string; place: Place; service: CanvasService; fleet: Fleet }) {
  const id = service.id ?? "";
  const versions = useQuery(serviceVersionsQuery(fleet, id));
  const history = useQuery(deployHistoryQuery(fleet, id));
  const { stage } = useStaging(namespace);
  const [problem, setProblem] = useState<string | null>(null);
  const running = "service_id" in service.spec && !service.mixed ? service.spec : null;

  const rollBack = (kept: ResolvedServiceSpec) => {
    setProblem(null);
    if (!("service_id" in service.spec)) return;
    let edits: PatchEdit[];
    try {
      edits = editsTo(service.spec, kept);
    } catch (error) {
      return setProblem(toErrorMessage(error, "That version can't be rolled back to here."));
    }
    if (edits.length === 0) return setProblem(`${service.name} already runs that version.`);
    stage.mutate(edits.map((edit) => ({ stage: { service_id: id, name: service.name, edit } })), {
      onSuccess: () => toast.success(`Staged a rollback of ${service.name}. Deploy it from the canvas.`),
    });
  };

  return (
    <section className="flex flex-col gap-3">
      <h2 className="text-base font-semibold">{service.name}</h2>
      {service.mixed ? <p className="text-sm text-warning">Its copies run different versions.</p> : null}
      <div className="flex flex-col gap-1">
        <h3 className="text-sm font-semibold">Versions</h3>
        {versions.data === undefined ? <Skeleton className="h-12" /> : versions.data.length === 0
          ? <p className="text-sm text-muted-foreground">No version is kept yet.</p>
          : (
            <ul className="flex flex-col gap-1">
              {versions.data.map((version) => {
                return (
                  <li key={version.digest} className="flex flex-wrap items-center gap-2 text-sm">
                    <span className="font-mono text-xs">{versionName(version)}</span>
                    <span className="min-w-0 truncate font-mono text-xs text-muted-foreground">{version.spec.container.image}</span>
                    <span className="text-muted-foreground">{when(versionAt(version))}</span>
                    {running !== null && isRunning(running, version) ? <Badge variant="secondary">Running</Badge>
                      : version.buildGone ? <span className="text-muted-foreground">No server that is on has its build.</span>
                      : <Button variant="outline" size="xs" disabled={stage.isPending || service.mixed || !fleet.settled} onClick={() => rollBack(version.spec)}>Roll back to this</Button>}
                  </li>
                );
              })}
            </ul>
          )}
        {problem !== null ? <p role="alert" className="text-sm text-destructive">{problem}</p> : null}
        {stage.isSuccess ? (
          <Link className="text-sm underline-offset-4 hover:underline" {...getDashboardDestination({ kind: "environment", ...place }, "architecture")}>Review and deploy</Link>
        ) : null}
      </div>
      <div className="flex flex-col gap-1">
        <h3 className="text-sm font-semibold">Deploys</h3>
        {history.data === undefined ? <Skeleton className="h-12" /> : history.data.deploys.length === 0
          ? history.data.unread.length > 0 ? null : <p className="text-sm text-muted-foreground">No Server recorded a copy yet.</p>
          : (
            <ul className="flex flex-col gap-1 text-sm">
              {history.data.deploys.slice(0, 20).map((record, index) => (
                <li key={index} className="flex flex-wrap items-center gap-2">
                  <span>{when(record.at)}</span>
                  <span className="text-muted-foreground">{record.server}</span>
                  <span className={record.outcome.outcome === "started" ? "" : "text-destructive"}>{OUTCOMES[record.outcome.outcome]}</span>
                  {record.digest === undefined ? null : <span className="font-mono text-xs text-muted-foreground">{record.digest.slice(0, 19)}</span>}
                  <Link className="text-muted-foreground underline-offset-4 hover:underline" to="/cloud/$organizationSlug/$projectSlug/$environmentSlug/logs" params={place} search={{ service: service.name }}>Logs</Link>
                </li>
              ))}
            </ul>
          )}
        {fleet.settled && history.data !== undefined && history.data.unread.length > 0
          ? <p className="text-sm text-muted-foreground">Couldn't read {history.data.unread.join(", ")}, so deploys there aren't listed.</p> : null}
      </div>
    </section>
  );
}
