import { useContext, useState } from "react";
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
import { templateLabel } from "#/modules/template-catalog/template-catalog";
import { useCatalogTemplates } from "#/modules/template-catalog/template-catalog.queries";
import { BottomBarSlot } from "./BottomBar";

type Phase =
  | { kind: "empty" }
  | { kind: "connect" }
  | { kind: "ready" }
  | { kind: "deploying"; progress: string | null }
  | { kind: "failed"; deployment: DeploymentSummary }
  | { kind: "settling"; reason: string | null }
  | { kind: "attention"; reason: string | null }
  | { kind: "live"; url: string | null };

/**
 * Onboarding over the staged canvas: what's done, the install line with its live progress until a Server joins, one
 * Deploy, then the address once it serves HTTPS. Live only shows once the latest Deployment applied and its domain is
 * ready; a deploy that stops, or a domain that needs the user, says so. It stands in for the bottom bar until it finishes.
 */
export function OnboardingReady({ environment, services, empty, staged, admitting, inFlight, latest, progress, noServers, onDeploy }: {
  environment: EnvironmentRef;
  services: readonly { readonly name: string; readonly template: { readonly id: string } | null }[];
  /** The Environment holds nothing to deploy. */
  empty: boolean;
  /** Changes wait to deploy. */
  staged: boolean;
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
  const domain = domains?.ok ? primaryDomain(domains.value.domains) : null;
  const catalog = useCatalogTemplates();
  // What the person knows it as: the Service visitors reach, else the first, by its template's name when it has one.
  const named = services.find((service) => service.name === domain?.service) ?? services[0];
  const label = named ? (named.template ? templateLabel(named.template, catalog) : named.name) : environment.project ?? "Your app";
  const phase = phaseOf({ empty, staged, noServers, admitting, inFlight, latest, progress, domain });
  const host = domain ? hostnameOf(domain) : null;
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
                <GoLive phase={phase} label={label} admitting={admitting} onDeploy={onDeploy} />
              </OnboardingStep>
            </OnboardingSteps>
          )}
        </OnboardingCard>
      </div>
    </div>,
    slot,
  );
}

function phaseOf({ empty, staged, noServers, admitting, inFlight, latest, progress, domain }: {
  empty: boolean;
  staged: boolean;
  noServers: boolean;
  admitting: boolean;
  inFlight: readonly DeploymentSummary[];
  latest: DeploymentSummary | null | undefined;
  progress: (id: string) => string | null;
  domain: DomainRow | null;
}): Phase {
  if (empty) return { kind: "empty" };
  if (noServers) return { kind: "connect" };
  const running = [...inFlight].reverse().find((deployment) => deployment.status === "running") ?? inFlight[0];
  if (admitting || running !== undefined) return { kind: "deploying", progress: running ? progress(running.id) : null };
  if (latest == null) return { kind: "ready" };
  if (latest.status === "failed" || latest.status === "unknown") return { kind: "failed", deployment: latest };
  if (latest.status !== "applied" || staged) return { kind: "ready" };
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
    case "live": return `${label} is live`;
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

/** The domain a person opens: a generated one first. */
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

function GoLive({ phase, label, admitting, onDeploy }: { phase: Phase; label: string; admitting: boolean; onDeploy: () => void }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  switch (phase.kind) {
    case "ready":
      return (
        <Button className="w-fit" disabled={admitting} onClick={onDeploy}>
          Deploy {label}
        </Button>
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
            <Button size="sm" disabled={admitting} onClick={onDeploy}>Try again</Button>
            <Button size="sm" variant="outline" nativeButton={false}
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
      <div className="flex items-center gap-3">
        <span aria-hidden className="flex size-8 shrink-0 items-center justify-center rounded-full bg-success text-background animate-in zoom-in-50 duration-500">
          <CheckIcon className="size-4" />
        </span>
        <p className="text-sm text-muted-foreground">{url ? "Deployed and serving HTTPS." : `${label} is running.`}</p>
      </div>
      {url ? (
        <div className="flex items-center gap-2 rounded-md border bg-muted p-2 pl-3">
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
