import { Suspense, type ReactNode } from "react";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { Effect, Schema } from "effect";
import { CheckIcon } from "lucide-react";
import { prefetchRemote } from "#/collections/route-data";
import { DashboardPage } from "#/components/dashboard-page";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { cn } from "#/lib/utils";
import { CONNECT_NOTICES, OFFER_MAX_LENGTH } from "#/modules/github/github-connect";
import { githubOfferQueryOptions, organizationGithubQueryOptions } from "#/modules/github/github-connect.queries";
import { useServers } from "#/modules/machines/use-servers";
import { organizationMembersQueryOptions } from "#/modules/organization/members.queries";
import { runtimeSnapshotQueryOptions } from "#/modules/runtime/runtime-snapshot.queries";
import { organizationKeys } from "#/modules/organization/organization-state.queries";
import { finishRefusal, setupProgress, type SetupStep } from "#/modules/organization-setup/organization-setup";
import { finishSetupServerFn } from "#/modules/organization-setup/organization-setup.functions";
import { type TrafficPlanControl, useTrafficPlan } from "#/modules/organization-setup/organization-setup.hooks";
import { TrafficPlanPicker } from "#/modules/organization-setup/traffic-plan-picker";
import { useClusterName } from "#/modules/cluster-name/cluster-name.hooks";
import { InstallCommand } from "#/modules/machines/add-server/install-command";
import { templateLabel } from "#/modules/template-catalog/template-catalog";
import { useCatalogTemplates } from "#/modules/template-catalog/template-catalog.queries";
import { GithubSettings } from "../-components/github-settings";

const STEPS = ["traffic", "server", "github", "app"] as const;
const SKIPPABLE = ["server", "github"] as const;
const lenient = <S extends Schema.Top>(schema: S) => Schema.optional(schema.pipe(Schema.catchDecoding(() => Effect.succeedNone)));

/**
 * Where Setup is lives in Cloud; the URL only says which step is open and which optional ones were skipped, so a reload
 * or a trip to GitHub comes back to the same place. A GitHub connect started here lands back with its outcome.
 */
const SetupSearch = Schema.Struct({
  step: lenient(Schema.Literals(STEPS)),
  skip: lenient(Schema.Array(Schema.Literals(SKIPPABLE))),
  connect: lenient(Schema.Literals(CONNECT_NOTICES)),
  offer: lenient(Schema.String.check(Schema.isMaxLength(OFFER_MAX_LENGTH))),
  template: lenient(Schema.String),
});

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/setup")({
  staticData: { bare: true },
  validateSearch: Schema.toStandardSchemaV1(SetupSearch),
  loaderDeps: ({ search }) => ({ offer: search.offer }),
  loader: ({ context, params, deps }) => prefetchRemote(
    context,
    runtimeSnapshotQueryOptions(params.organizationSlug),
    organizationGithubQueryOptions(params.organizationSlug),
    organizationMembersQueryOptions(params.organizationSlug),
    ...deps.offer === undefined ? [] : [githubOfferQueryOptions(params.organizationSlug, deps.offer)],
  ),
  component: SetupPage,
});

/**
 * An Organization's first run, one decision per step: how visitors reach your apps, then a server, GitHub and a first
 * app, each of which can wait. Every page of the Organization opens here until it finishes. Arriving from a template's
 * Deploy link, it is that template's: GitHub waits unless opened, and Finish goes on to the template.
 */
function SetupPage() {
  const { template } = Route.useSearch();
  const catalog = useCatalogTemplates();
  return (
    <DashboardPage width="content" title={template === undefined ? "Set up your organization" : `Deploy ${templateLabel({ id: template }, catalog)}`} className="max-w-2xl">
      <Suspense fallback={<SetupStepsPending />}>
        <SetupSteps />
      </Suspense>
    </DashboardPage>
  );
}

function SetupStepsPending() {
  return (
    <div aria-hidden className="flex flex-col gap-3">
      {STEPS.map((step) => (
        <div key={step} className="flex items-center gap-3 rounded-xl border border-transparent bg-muted/50 p-4">
          <Skeleton className="size-6 shrink-0 rounded-full" />
          <Skeleton className="h-5 w-52 max-w-full" />
        </div>
      ))}
    </div>
  );
}

function SetupSteps() {
  const { organizationSlug } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const traffic = useTrafficPlan(organizationSlug);
  const { servers } = useServers(organizationSlug);
  const github = useSuspenseQuery(organizationGithubQueryOptions(organizationSlug)).data;
  const skipped = new Set<SetupStep>(search.skip ?? []);
  const hasServer = servers.length > 0;
  const template = search.template;
  const progress = setupProgress({ cluster: hasServer, plan: traffic.plan, servers: servers.length, githubAccounts: github.accounts.length },
    template === undefined ? skipped : new Set([...skipped, "github"]));
  // Coming back from GitHub opens its step to show how the connect went.
  const open: SetupStep = search.step ?? (search.connect !== undefined || search.offer !== undefined ? "github" : progress.next);
  const go = (next: { step?: SetupStep; skip?: readonly (typeof SKIPPABLE)[number][] }) =>
    void navigate({ search: (prev) => ({ ...prev, connect: undefined, offer: undefined, ...next }), replace: true });
  const skip = (step: (typeof SKIPPABLE)[number]) => go({ step: undefined, skip: [...new Set([...(search.skip ?? []), step])] });
  const finish = useFinishSetup(organizationSlug, template);
  const refusal = finishRefusal({ cluster: hasServer, plan: traffic.plan });
  const stepProps = (step: SetupStep) => ({
    open: open === step,
    done: progress.done[step] || skipped.has(step),
    onOpen: () => go({ step }),
  });

  return (
    <ol className="flex flex-col gap-3">
        <Step n={1} title="Choose how visitors reach your apps" {...stepProps("traffic")}
          summary={hasServer ? "Your servers chose already. Change it under Servers, Public networking."
            : traffic.plan === null ? null
            : traffic.plan.kind === "public" ? "Public ports 80 and 443"
            : <>Cloudflare Tunnel on <span className="font-mono">{traffic.plan.zone}</span></>}>
          {hasServer ? (
            <p className="text-sm text-muted-foreground">Your servers chose already. Change it under Servers, Public networking after setup.</p>
          ) : (
            <TrafficPlanPicker organizationSlug={organizationSlug} traffic={traffic} onChosen={() => go({ step: undefined })} />
          )}
        </Step>
        <Step n={2} title="Add a server" optional {...stepProps("server")}
          summary={hasServer ? `${servers.map(({ machine }) => machine.name).join(", ")} online` : skipped.has("server") ? "Skipped" : null}>
          <ServerStep organizationSlug={organizationSlug} traffic={traffic} onSkip={() => skip("server")} />
        </Step>
        <Step n={3} title="Connect GitHub" optional {...stepProps("github")}
          summary={github.accounts.length > 0 ? github.accounts.map((account) => account.login).join(", ") : skipped.has("github") ? "Skipped" : null}>
          <div className="flex flex-col gap-3">
            <GithubSettings organizationSlug={organizationSlug} notice={search.connect} offer={search.offer} returnTo="setup"
              clearConnectSearch={() => go({})} />
            {github.accounts.length > 0 ? (
              <Button variant="outline" className="w-fit" onClick={() => go({ step: undefined })}>Continue</Button>
            ) : (
              <Button variant="ghost" className="w-fit" onClick={() => skip("github")}>Skip for now</Button>
            )}
          </div>
        </Step>
        <Step n={4} title="Finish" {...stepProps("app")} done={false} summary={null}>
          <div className="flex flex-col gap-3">
            {refusal === null && template !== undefined ? null : (
              <p className="text-sm text-muted-foreground">
                {refusal ?? "You can add servers, GitHub accounts and apps any time after this."}
              </p>
            )}
            <div className="flex flex-wrap gap-2">
              <Button disabled={refusal !== null || finish.isPending} onClick={() => finish.mutate("app")}>
                {finish.isPending && finish.variables === "app" ? <Spinner data-icon="inline-start" /> : null}
                {template === undefined ? "Finish and add an app" : "Continue"}
              </Button>
              <Button variant="outline" disabled={refusal !== null || finish.isPending} onClick={() => finish.mutate("dashboard")}>
                {finish.isPending && finish.variables === "dashboard" ? <Spinner data-icon="inline-start" /> : null}
                Go to dashboard
              </Button>
            </div>
            {finish.error === null ? null : <p role="alert" className="text-sm text-destructive">{toErrorMessage(finish.error, "Couldn't finish setup. Try again.")}</p>}
          </div>
        </Step>
      </ol>
  );
}

/** Ends Setup, then reads the Organization again so its gate lets every page open, and goes on. */
function useFinishSetup(organizationSlug: string, template: string | undefined) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  return useMutation({
    mutationFn: async (to: "app" | "dashboard") => {
      await finishSetupServerFn({ data: { organizationSlug } });
      await queryClient.invalidateQueries({ queryKey: organizationKeys.all, refetchType: "all" });
      await (to === "app"
        ? navigate({ to: "/cloud/$organizationSlug/new", params: { organizationSlug }, search: { template }, replace: true })
        : navigate({ to: "/cloud/$organizationSlug/~", params: { organizationSlug }, replace: true }));
    },
  });
}

function Step({ n, title, optional, open, done, summary, onOpen, children }: {
  n: number;
  title: string;
  optional?: boolean;
  open: boolean;
  done: boolean;
  summary: ReactNode;
  onOpen: () => void;
  children: ReactNode;
}) {
  return (
    <li className={cn("flex flex-col gap-4 rounded-xl border p-4", open ? "bg-card" : "border-transparent bg-muted/50")}>
      <div className="flex items-center gap-3">
        <span aria-hidden className={cn("flex size-6 shrink-0 items-center justify-center rounded-full border text-xs",
          done ? "border-success bg-success text-background" : open ? "border-foreground" : "text-muted-foreground")}>
          {done ? <CheckIcon className="size-3.5" /> : n}
        </span>
        <div className="flex min-w-0 flex-1 flex-col">
          <span className={cn("font-medium", !open && !done && "text-muted-foreground")}>
            {title}
            {optional ? <span className="font-normal text-muted-foreground"> · Optional</span> : null}
          </span>
          {!open && summary !== null ? <span className="truncate text-sm text-muted-foreground">{summary}</span> : null}
        </div>
        {open ? null : <Button variant="ghost" size="sm" onClick={onOpen}>{done ? "Change" : "Open"}</Button>}
      </div>
      {open ? <div className="pl-9">{children}</div> : null}
    </li>
  );
}

function ServerStep({ organizationSlug, traffic, onSkip }: {
  organizationSlug: string;
  traffic: TrafficPlanControl;
  onSkip: () => void;
}) {
  const cluster = useClusterName(organizationSlug);
  const { servers } = useServers(organizationSlug);
  if (servers.length > 0) {
    return <p className="text-sm text-muted-foreground">Add more servers from the Servers page after setup.</p>;
  }
  return (
    <div className="flex min-w-0 flex-col gap-3">
      <InstallCommand organizationSlug={organizationSlug} cluster={{ name: cluster, traffic }} />
      <Button variant="ghost" className="w-fit" onClick={onSkip}>Skip for now</Button>
    </div>
  );
}
