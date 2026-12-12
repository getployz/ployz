import { useContext, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { createPortal } from "react-dom";
import { Link, useParams } from "@tanstack/react-router";
import type { DeploymentSummary, DomainRow, EnvironmentRef } from "@ployz/sdk";
import { CheckIcon, ExternalLinkIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { CopyButton } from "#/components/copy-button";
import { Spinner } from "#/components/ui/spinner";
import { DEPLOYMENT_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { domainsQuery, useCachedStoreView } from "#/modules/config-store/store-view.queries";
import { useServers } from "#/modules/machines/use-servers";
import { OnboardingCard, OnboardingStep, OnboardingSteps } from "#/modules/onboarding/onboarding-card";
import { ConnectServer } from "#/modules/onboarding/connect-server";
import { useFinishOnboarding } from "#/modules/onboarding/onboarding.hooks";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { RiskyLines } from "#/modules/deploy-approval/change-rows";
import { isPending } from "#/modules/deploy-approval/deploy-tap";
import { deployPlanQueryOptions } from "#/modules/deploy-approval/deploy-plan.queries";
import { FieldGroup } from "#/components/ui/field";
import { type Awaiting, typedSecrets } from "#/modules/sealing/typed-secrets";
import { TypedSecretFields } from "#/modules/sealing/typed-secret-fields";
import { templateLabel } from "#/modules/template-catalog/template-catalog";
import { useCatalogTemplates } from "#/modules/template-catalog/template-catalog.queries";
import { BottomBarSlot } from "./BottomBar";
import type { DeployReview } from "./useStoreChangeActions";

type Phase =
  | { kind: "empty" }
  | { kind: "connect" }
  | { kind: "ready" }
  | { kind: "deploying"; progress: string | null }
  | { kind: "failed"; deployment: DeploymentSummary }
  | { kind: "settling"; reason: string | null }
  | { kind: "attention"; reason: string | null }
  | { kind: "live"; url: string | null };

export function OnboardingReady({ environment, services, empty, undeployed, admitting, review, inFlight, latest, progress, noServers, onDeploy }: {
  environment: EnvironmentRef;
  review: DeployReview | null;
  services: readonly { readonly name: string; readonly template: { readonly id: string } | null }[];
  empty: boolean;
  undeployed: boolean;
  admitting: boolean;
  inFlight: readonly DeploymentSummary[];
  latest: DeploymentSummary | null | undefined;
  progress: (id: string) => string | null;
  noServers: boolean;
  onDeploy: () => void;
}) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const slot = useContext(BottomBarSlot);
  const [open, setOpen] = useState(true);
  const finish = useFinishOnboarding(params.organizationSlug);
  const domains = useCachedStoreView(params.organizationSlug, domainsQuery(environment));
  const domain = domains?.ok ? primaryDomain(domains.value.domains) : undefined;
  const catalog = useCatalogTemplates();
  const label = appLabel(services, domain ?? null, catalog) ?? environment.project ?? "Your app";
  const phase = phaseOf({ empty, undeployed, noServers, admitting, inFlight, latest, progress, domain });
  const host = domain ? hostnameOf(domain) : null;
  const scope = useCollectionScope();
  const plan = useQuery({
    ...deployPlanQueryOptions(params.organizationSlug, scope, { environment, services: [] }),
    enabled: phase.kind === "ready",
  });
  const planned = plan.status === "success" && plan.fetchStatus === "idle" ? plan.data : undefined;
  const pending = planned?.kind === "refused" && isPending(planned.details) ? planned.details : null;
  const awaiting = pending === null ? []
    : pending.pending.flatMap((item) => "input" in item && typedSecrets.get(pending.environment, item.service, item.key) === undefined ? [item] : []);
  if (slot === null) return null;

  if (!open) {
    return createPortal(
      <div role="group" aria-label="Onboarding" className="bottom-bar">
        <div className="bottom-bar-row">
          <p className="min-w-0 flex-1 truncate pr-3 text-sm font-medium">{summaryOf(phase, label)}</p>
          <Button onClick={() => setOpen(true)}>Resume</Button>
        </div>
      </div>,
      slot,
    );
  }

  const live = phase.kind === "live";
  return createPortal(
    <div className="absolute inset-0 z-40 flex justify-center overflow-y-auto bg-background/50 px-4 pt-[6vh] pb-8">
      <div className="w-full max-w-lg">
        <OnboardingCard
          title={titleOf(phase, label)}
          action={live ? null : (
            <Button variant="ghost" size="sm" onClick={() => setOpen(false)}>Configure</Button>
          )}
          footer={live ? null : (
            <Button variant="ghost" size="sm" disabled={finish.isPending} onClick={() => finish.mutate()}>
              Skip for now
            </Button>
          )}
        >
          {live ? (
            <Live label={label} url={phase.url} finishing={finish.isPending} onFinish={() => finish.mutate()} />
          ) : (
            <OnboardingSteps>
              <OnboardingStep n={1} state="done" label="Signed in" />
              <OnboardingStep n={2} state={phase.kind === "empty" ? "active" : "done"} label={phase.kind === "empty" ? "Add something to deploy" : `${label} staged`}>
                <Button variant="outline" size="sm" onClick={() => setOpen(false)}>Open canvas</Button>
              </OnboardingStep>
              <OnboardingStep n={3} state={noServers ? (phase.kind === "empty" ? "waiting" : "active") : "done"} label={noServers ? "Connect a server" : <ServerConnected />}>
                <ConnectServer organizationSlug={params.organizationSlug} />
              </OnboardingStep>
              <OnboardingStep n={4} state={noServers || phase.kind === "empty" ? "waiting" : "active"} label={host ? <>Live at <span className="font-mono">{host}</span></> : "Go live"}>
                <GoLive phase={phase} label={label} admitting={admitting || plan.fetchStatus === "fetching"} review={review} environment={pending?.environment ?? ""} awaiting={awaiting} onDeploy={onDeploy} />
              </OnboardingStep>
            </OnboardingSteps>
          )}
        </OnboardingCard>
      </div>
    </div>,
    slot,
  );
}

function phaseOf({ empty, undeployed, noServers, admitting, inFlight, latest, progress, domain }: {
  empty: boolean;
  undeployed: boolean;
  noServers: boolean;
  admitting: boolean;
  inFlight: readonly DeploymentSummary[];
  latest: DeploymentSummary | null | undefined;
  progress: (id: string) => string | null;
  domain: DomainRow | null | undefined;
}): Phase {
  if (empty) return { kind: "empty" };
  if (noServers) return { kind: "connect" };
  const running = [...inFlight].reverse().find((deployment) => deployment.status === "running") ?? inFlight[0];
  if (admitting || running !== undefined) return { kind: "deploying", progress: running ? progress(running.id) : null };
  if (latest == null) return { kind: "ready" };
  if (latest.status === "failed" || latest.status === "unknown") return { kind: "failed", deployment: latest };
  if (latest.status !== "applied" || undeployed) return { kind: "ready" };
  if (domain === undefined) return { kind: "settling", reason: null };
  if (domain === null) return { kind: "live", url: null };
  if (domain.status === "ready") return { kind: "live", url: `https://${hostnameOf(domain)}` };
  if (domain.status === "setting_up") return { kind: "settling", reason: domain.reason };
  return { kind: "attention", reason: domain.reason };
}

function titleOf(phase: Phase, label: string) {
  switch (phase.kind) {
    case "empty": return "Almost there";
    case "connect":
    case "ready": return `${label} is ready to deploy`;
    case "deploying":
    case "settling": return `Deploying ${label}`;
    case "failed": return `${label} didn't deploy`;
    case "attention": return `${label} is deployed`;
    case "live": return phase.url ? `${label} is live` : `${label} is running`;
  }
}

function summaryOf(phase: Phase, label: string) {
  switch (phase.kind) {
    case "empty": return "Add something to deploy";
    case "connect": return "Connect a server to deploy";
    case "ready": return `${label} is ready to deploy`;
    case "deploying":
    case "settling": return `Deploying ${label}…`;
    case "failed": return `${label} didn't deploy`;
    case "attention": return `${label} needs attention`;
    case "live": return `${label} is live`;
  }
}

function appLabel(
  services: readonly { readonly name: string; readonly template: { readonly id: string } | null }[],
  domain: DomainRow | null,
  catalog: Parameters<typeof templateLabel>[1],
) {
  const reached = services.find((service) => service.name === domain?.service) ?? services[0];
  if (reached === undefined) return null;
  return reached.template ? templateLabel(reached.template, catalog) : reached.name;
}

function primaryDomain(domains: readonly DomainRow[]) {
  return domains.find((domain) => domain.kind === "generated") ?? domains[0] ?? null;
}

function hostnameOf(domain: DomainRow) {
  return domain.kind === "generated" ? domain.hostname ?? domain.prefix : domain.hostname;
}

function ServerConnected() {
  const { organizationSlug } = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const { servers } = useServers(organizationSlug);
  const name = servers[0]?.machine.name;
  return name ? <><span className="font-mono">{name}</span> connected</> : "Server connected";
}

function GoLive({ phase, label, admitting, review, environment, awaiting, onDeploy }: {
  phase: Phase;
  label: string;
  admitting: boolean;
  review: DeployReview | null;
  environment: string;
  awaiting: readonly Awaiting[];
  onDeploy: () => void;
}) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const [typed, setTyped] = useState<ReadonlyMap<string, string>>(new Map());
  const deploy = () => {
    for (const item of awaiting) typedSecrets.keep(environment, item.service, item.key, typed.get(item.input) ?? "");
    setTyped(new Map());
    onDeploy();
  };
  if (review !== null) {
    return (
      <div className="flex min-w-0 flex-col gap-3 overflow-x-auto">
        <RiskyLines draft={review.ask?.draft ?? null} names={review.ask?.names ?? new Map()} picks={review.ask?.picks ?? []} extra={review.extra} />
        <div className="flex flex-wrap gap-2">
          <Button autoFocus onClick={review.confirm}>Deploy {label}</Button>
          <Button variant="outline" onClick={review.cancel}>Cancel</Button>
        </div>
      </div>
    );
  }
  switch (phase.kind) {
    case "ready":
      return (
        <form className="flex flex-col gap-3" onSubmit={(event) => { event.preventDefault(); deploy(); }}>
          {awaiting.length > 0 ? (
            <FieldGroup><TypedSecretFields awaiting={awaiting} values={typed} onChange={setTyped} /></FieldGroup>
          ) : null}
          <Button type="submit" className="w-fit" disabled={admitting || awaiting.some((item) => !typed.get(item.input))}>
            Deploy {label}
          </Button>
        </form>
      );
    case "deploying":
      return <Waiting>{phase.progress ?? "Starting…"}</Waiting>;
    case "settling":
      return <Waiting>{phase.reason ?? "Getting a certificate…"}</Waiting>;
    case "failed":
      return (
        <div className="flex flex-col gap-3">
          <p role="alert" className="text-sm text-destructive">The deploy stopped before {label} started.</p>
          <div className="flex flex-wrap gap-2">
            <Button disabled={admitting} onClick={onDeploy}>Try again</Button>
            <Button variant="outline" nativeButton={false}
              render={<Link to={DEPLOYMENT_ROUTE_TO} params={{ ...params, deploymentId: phase.deployment.id }} />}>
              See what happened
            </Button>
          </div>
        </div>
      );
    case "attention":
      return <p className="text-sm text-muted-foreground">{phase.reason ?? "Its address isn't serving yet."}</p>;
    default:
      return null;
  }
}

function Waiting({ children }: { children: string }) {
  return (
    <p role="status" className="flex min-w-0 items-center gap-2 text-sm text-muted-foreground">
      <Spinner className="shrink-0" />
      <span className="truncate">{children}</span>
    </p>
  );
}

function Live({ label, url, finishing, onFinish }: { label: string; url: string | null; finishing: boolean; onFinish: () => void }) {
  return (
    <div className="flex flex-col gap-4">
      {url ? (
        <div className="flex items-center gap-2 rounded-md border bg-muted p-2 pl-3 animate-in fade-in-0 zoom-in-95 duration-500">
          <CheckIcon aria-hidden className="size-4 shrink-0 text-success" />
          <span className="min-w-0 flex-1 truncate font-mono text-sm">{url.replace(/^https:\/\//u, "")}</span>
          <CopyButton value={url} variant="ghost" />
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        {url ? (
          <Button nativeButton={false} render={<a href={url} target="_blank" rel="noreferrer" onClick={onFinish} />}>
            <ExternalLinkIcon data-icon="inline-start" />
            Open {label}
          </Button>
        ) : null}
        <Button variant={url ? "outline" : "default"} disabled={finishing} onClick={onFinish}>Go to project</Button>
      </div>
    </div>
  );
}
