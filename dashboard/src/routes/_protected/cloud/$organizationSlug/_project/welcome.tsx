import { Background, BackgroundVariant, ReactFlow, ReactFlowProvider } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { createFileRoute, redirect } from "@tanstack/react-router";
import { Schema } from "effect";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ENVIRONMENT_INDEX_ROUTE_TO } from "#/lib/environment-routes";
import { requireStoreProjects } from "#/modules/config-store/store.route-data";
import { OnboardingCard, OnboardingStep, OnboardingSteps } from "#/modules/onboarding/onboarding-card";
import { useDefaultTraffic, useFinishOnboarding } from "#/modules/onboarding/onboarding.hooks";
import { type Intent, intentOf, IntentSearch } from "#/modules/onboarding/intent";
import { templateLabel } from "#/modules/template-catalog/template-catalog";
import { useQuery } from "@tanstack/react-query";
import type { TemplateSpec } from "@ployz/sdk";
import { useServers } from "#/modules/machines/use-servers";
import { ConnectServer } from "#/modules/onboarding/connect-server";
import { templateSpecOptions, useCatalogTemplates } from "#/modules/template-catalog/template-catalog.queries";
import { ServiceCreateCommand } from "./-components/service-create/service-create-command";

/**
 * Where every new Organization starts, and the only page it opens besides its Projects until onboarding finishes. It
 * stages what the person came to deploy, or asks what that is, then hands over to the ready card on its canvas. An
 * Organization that already has a Project, staged from the CLI or an earlier visit, goes straight there.
 */
export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_project/welcome")({
  validateSearch: Schema.toStandardSchemaV1(IntentSearch),
  loaderDeps: ({ search }) => ({ intent: intentOf(search) }),
  loader: async ({ context, params, deps }) => {
    if (deps.intent.kind !== "none") return;
    const [project] = await requireStoreProjects(context, params.organizationSlug);
    if (project === undefined) return;
    throw redirect({
      to: ENVIRONMENT_INDEX_ROUTE_TO,
      params: { organizationSlug: params.organizationSlug, projectSlug: project.name, environmentSlug: project.default_environment },
      replace: true,
    });
  },
  component: WelcomePage,
});

function WelcomePage() {
  const { organizationSlug } = Route.useParams();
  const intent = intentOf(Route.useSearch());
  const catalog = useCatalogTemplates();
  const finish = useFinishOnboarding(organizationSlug);
  useDefaultTraffic(organizationSlug);
  const name = intentName(intent, catalog);
  const { servers } = useServers(organizationSlug);
  const spec = useQuery({ ...templateSpecOptions(intent.kind === "template" ? intent.template : ""), enabled: intent.kind === "template" }).data;
  // A password the template asks for is sealed to the Cluster's key, which the first Server makes: it joins first.
  const serverFirst = servers.length === 0 && spec?.ok === true && asksForSecret(spec.value);
  const stage = intent.kind === "template" && spec === undefined ? (
    <p role="status" className="flex min-w-0 items-center gap-2 text-sm text-muted-foreground">
      <Spinner className="shrink-0" />
      <span className="truncate">Setting up {name}…</span>
    </p>
  ) : <ServiceCreateCommand organizationSlug={organizationSlug} intent={intent} onboarding />;

  return (
    <div className="relative flex min-h-full justify-center px-4 pt-[8vh] pb-10">
      <div className="pointer-events-none absolute inset-0" aria-hidden="true">
        <ReactFlowProvider>
          <ReactFlow nodes={[]} edges={[]} nodesDraggable={false} nodesConnectable={false} panOnDrag={false} zoomOnScroll={false} proOptions={{ hideAttribution: true }}>
            <Background variant={BackgroundVariant.Dots} gap={16} size={1} />
          </ReactFlow>
        </ReactFlowProvider>
      </div>
      <div className="relative w-full max-w-lg">
        <h1 className="sr-only">Welcome</h1>
        <OnboardingCard
          title={name === null ? "What are you deploying?" : `Deploy ${name}`}
          footer={
            <Button variant="ghost" size="sm" disabled={finish.isPending} onClick={() => finish.mutate()}>
              Skip for now
            </Button>
          }
        >
          <OnboardingSteps>
            <OnboardingStep n={1} state="done" label="Signed in" />
            {serverFirst ? (
              <>
                <OnboardingStep n={2} state="active" label="Connect a server">
                  <ConnectServer organizationSlug={organizationSlug} hint={`Run this on any Linux server as root. ${name} asks for a password next, sealed to it.`} />
                </OnboardingStep>
                <OnboardingStep n={3} state="waiting" label={`Set up ${name}`} />
              </>
            ) : servers.length > 0 ? (
              <>
                <OnboardingStep n={2} state="done" label={<><span className="font-mono">{servers[0]?.machine.name}</span> connected</>} />
                <OnboardingStep n={3} state="active" label={name === null ? "Pick what to deploy" : `Set up ${name}`}>{stage}</OnboardingStep>
              </>
            ) : (
              <>
                <OnboardingStep n={2} state="active" label={name === null ? "Pick what to deploy" : `Set up ${name}`}>{stage}</OnboardingStep>
                <OnboardingStep n={3} state="waiting" label="Connect a server" />
              </>
            )}
            <OnboardingStep n={4} state="waiting" label="Go live" />
          </OnboardingSteps>
        </OnboardingCard>
      </div>
    </div>
  );
}

function asksForSecret(spec: TemplateSpec) {
  return (spec.inputs ?? []).some((input) => input.kind === "secret" && input.required && input.default == null);
}

function intentName(intent: Intent, catalog: Parameters<typeof templateLabel>[1]) {
  switch (intent.kind) {
    case "template": return templateLabel({ id: intent.template }, catalog);
    case "image": return intent.image;
    case "repo": return intent.repo;
    case "none": return null;
  }
}
