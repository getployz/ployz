import { useMutation } from "@tanstack/react-query";
import { BoxIcon } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { isPublicError, toErrorMessage } from "#/lib/error-message";
import { cn } from "#/lib/utils";
import { useRuntimeContainers, useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { copiesState } from "../environment-model";
import { controlServiceServerFn } from "../live-cluster.functions";
import type { ServiceAction } from "../service-control.server";
import { leftToSay, type ServiceRun, serviceRuns } from "../service-runs";
import { PushedHint } from "./deploy-on-push";
import { TONES } from "./environment-canvas";

const LABEL = { restart: "Restart", stop: "Stop", start: "Start" } satisfies Record<ServiceAction, string>;
const DONE = { restart: "Restarted", stop: "Stopped", start: "Started" } satisfies Record<ServiceAction, string>;

type Place = { organizationSlug: string; namespace: string };

function useServiceRuns({ organizationSlug, namespace }: Place) {
  const containers = useRuntimeContainers(organizationSlug);
  const { machines } = useRuntimeLens(organizationSlug);
  return serviceRuns(containers, machines, namespace);
}

/** What the person is about to take down, by name. */
function consequence(run: ServiceRun, action: "restart" | "stop") {
  const what = run.hosts.length === 0 ? run.name : run.hosts.join(", ");
  if (action === "restart") return run.serving > 1 ? `${run.name} restarts one copy at a time.` : `${what} will be down until the restart finishes.`;
  return `${what} will be down until you start or deploy ${run.name}.`;
}

/**
 * Restart, stop and start one Service. The server function asks the Servers with Cloud's own connection, so none of it
 * needs a passkey; it asks first only when it takes down something that serves.
 */
function ServiceControls({ organizationSlug, namespace, run, className }: Place & { run: ServiceRun; className?: string }) {
  const [asking, setAsking] = useState<"restart" | "stop" | null>(null);
  const control = useMutation({
    mutationFn: (action: ServiceAction) => controlServiceServerFn({ data: { organizationSlug, namespace, service: run.name, action } }),
    onSuccess: (result, action) => {
      if (result.finished && result.failed.length === 0) toast.success(`${DONE[action]} ${run.name}.`);
    },
  });
  const running = run.copies.some((copy) => copy.state === "running" || copy.state === "restarting");
  const down = run.copies.some((copy) => copy.unrouted || (copy.state !== "running" && copy.state !== "restarting"));
  const actions: ServiceAction[] = [...(running ? ["restart", "stop"] as const : []), ...(down ? ["start"] as const : [])];
  const left = control.data === undefined ? [] : leftToSay(run, control.variables, control.data);
  const press = (action: ServiceAction) => {
    const takesDown = action === "stop" ? run.serving > 0 : action === "restart" && (run.serving === 1 || (run.serving > 0 && run.serversOff.length > 0));
    if (takesDown && action !== "start") setAsking(action);
    else control.mutate(action);
  };

  return (
    <div className={cn("flex flex-col gap-2", className)}>
      <div className="flex flex-wrap gap-2">
        {actions.map((action) => (
          <Button key={action} variant="outline" size="sm" aria-label={`${LABEL[action]} ${run.name}`}
            disabled={control.isPending || run.outdated.length > 0} onClick={() => press(action)}>
            {control.isPending && control.variables === action ? <Spinner data-icon="inline-start" /> : null}
            {LABEL[action]}
          </Button>
        ))}
      </div>
      {run.outdated.length > 0 ? <p className="text-xs text-muted-foreground">Restart, stop and start need a newer Ployz on {run.outdated.join(", ")}.</p> : null}
      {control.isPending && control.variables === "restart" && run.serving > 1
        ? <p role="status" className="text-xs text-muted-foreground">One copy at a time, so {run.name} stays up.</p> : null}
      {control.isError ? <p role="alert" className="text-sm text-destructive">{isPublicError(control.error)
        ? toErrorMessage(control.error, `${run.name} didn't change.`)
        : `Couldn't reach Ployz Cloud, so the ${control.variables} may be unfinished. Reload, then check ${run.name}.`}</p> : null}
      {left.map((line) => <p key={line} role="alert" className="text-sm text-warning">{line}</p>)}
      {asking === null ? null : (
        <ConfirmDialog
          open
          onOpenChange={(open) => { if (!open) setAsking(null); }}
          title={`${LABEL[asking]} ${run.name}?`}
          description={(
            <div className="flex flex-col gap-2">
              <p>{consequence(run, asking)}</p>
              {asking === "restart" && run.serversOff.length > 0
                ? <p>{run.serversOff.join(", ")} {run.serversOff.length === 1 ? "is" : "are"} offline. {run.name} may not come back until {run.serversOff.length === 1 ? "it is" : "they are"} online.</p> : null}
              {asking === "stop" && run.offline.length > 0
                ? <p>{run.offline.join(", ")} is offline. Its copy won't be stopped, and may run when the server is back.</p> : null}
            </div>
          )}
          actionLabel={LABEL[asking]}
          variant={asking === "stop" ? "destructive" : "default"}
          onConfirm={() => {
            setAsking(null);
            control.mutate(asking);
          }}
        />
      )}
    </div>
  );
}

/** One Service's controls in the inspector, from Cloud's rows as everywhere else; none until a Server reports it. */
export function InspectorControls({ name, ...place }: Place & { name: string }) {
  const run = useServiceRuns(place).find((one) => one.name === name);
  return run === undefined ? null : <ServiceControls {...place} run={run} />;
}

/** The Environment's Services before this visit connects: how each runs, with its controls. */
export function EnvironmentServices(place: Place) {
  const runs = useServiceRuns(place);
  if (runs.length === 0) return null;
  return (
    <div className="mb-auto w-full max-w-2xl">
      <SettingsSection id="services" title="Services">
        <SettingsList label="Services">
          {runs.map((run) => {
            const state = run.copies.length === 0 ? null : copiesState({ isNew: false, copies: run.copies });
            return (
              <SettingsListItem key={run.name} media={<BoxIcon />} label={run.name} commit="none"
                hint={(
                  <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
                    {state === null ? null : <span className="flex items-center gap-1.5"><span className={cn("size-2 rounded-full", TONES[state.tone])} />{state.words}</span>}
                    {run.offline.length > 0 ? <span>{run.offline.join(", ")} offline</span> : null}
                    <PushedHint {...place} service={run.name} />
                  </span>
                )}
                actions={<ServiceControls {...place} run={run} className="items-end text-right" />}
              />
            );
          })}
        </SettingsList>
      </SettingsSection>
    </div>
  );
}
