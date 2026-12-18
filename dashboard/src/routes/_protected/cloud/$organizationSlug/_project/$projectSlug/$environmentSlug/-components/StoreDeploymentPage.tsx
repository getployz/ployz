import { useState, type ReactNode } from "react";
import { Link, useLoaderData, useNavigate, useParams } from "@tanstack/react-router";
import type { DeploymentView } from "@ployz/sdk";
import { ArrowLeftIcon, CircleSlashIcon, CircleXIcon, MoreVerticalIcon } from "lucide-react";
import { toast } from "sonner";
import { DeletionDialog } from "#/components/deletion-dialog";
import { DeploymentStatusIcon } from "#/components/deployment-status-icon";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { useForgetOverSession } from "#/modules/passkeys/use-browser-session";
import { buttonVariants } from "#/components/ui/button-variants";
import { Empty, EmptyDescription } from "#/components/ui/empty";
import {
  AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { RelativeTime, RunningTime } from "#/components/relative-time";
import { useRuntimeLens } from "#/modules/runtime/use-runtime-lens";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "#/components/ui/dropdown-menu";
import {
  admission, deploymentActions, deploymentByline, deploymentLabel, deploymentLight, deploymentStatusLabel, freshRollback, nodeApplied,
  rollbackConfirm, showCancelling, type DeploymentAction,
} from "#/modules/config-store/store-deployments";
import { deploymentQuery, useStoreView } from "#/modules/config-store/store-view.queries";
import { useStoreCancelling } from "#/modules/config-store/store-pending";
import { useStoreWriter } from "#/modules/config-store/store-write";
import { StoreRefused } from "#/lib/refusal";
import { useVolumeLossCheck, type VolumeLossCheck } from "#/modules/config-store/use-volume-loss-check";
import { useCopiesWait, useStorageSteps } from "#/modules/volume-placement/volume-placement.hooks";
import { formatDuration } from "#/utils/relative-time";
import { makeRunGraph, type RunGraph } from "#/modules/config-store/deployments/run-graph";
import { RunTimeline } from "./deployments/RunTimeline";
import { failedAt, terminalMessage, working } from "#/modules/config-store/deployments/run-waterfall";
import { deploymentDestination, nodeDestination, type RunSearch } from "#/modules/config-store/deployments/run-search";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO, VERSIONS_ROUTE_TO } from "#/lib/environment-routes";

/**
 * One Config Store Deployment's Run, the CLI's or this dashboard's: a short status, a message only when it ended
 * without doing all it planned, then its nodes as a waterfall with each warning on the row it is about. The picked
 * node (its `job`) opens beside it on a wide screen, and in a sheet on a phone.
 */
export function StoreDeploymentPage({ deploymentId, search }: { deploymentId: string; search: RunSearch }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const result = useStoreView(params.organizationSlug, deploymentQuery(deploymentId));
  const writer = useStoreWriter(params.organizationSlug);
  const cancelling = useStoreCancelling(params.organizationSlug, deploymentId);
  if (!result.ok) return <Empty variant="placeholder" className="m-4"><EmptyDescription>Deployment not found</EmptyDescription></Empty>;
  const deployment = showCancelling(result.value, cancelling);
  const cancel = () => void writer.commit({ command: "cancel", deployment: deployment.id });
  const graph = makeRunGraph(deployment);
  const pick = (job: string | undefined) =>
    void navigate({ ...deploymentDestination(params, deploymentId, { ...search, job }), replace: true });
  return (
    <RunTimeline deployment={deployment} graph={graph} selected={search.job} onSelect={pick}
      header={<RunHeader deployment={deployment} graph={graph} search={search} onCancel={cancel} />} />
  );
}

/**
 * The Run's header: back to the node it was opened from, its title and one status line over who started it, the
 * version it ships and when. A Deployment that ended without doing all it planned says why and what to do next.
 */
function RunHeader({ deployment, graph, search, onCancel }: {
  deployment: DeploymentView; graph: RunGraph; search: RunSearch; onCancel: () => void;
}) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  // With no Server, nothing can run it: the way on is adding one.
  const { noServers } = useRuntimeLens(params.organizationSlug);
  const storage = useStorageSteps(params.organizationSlug)(deployment.id);
  const services = deployment.nodes.filter((node) => node.type === "service");
  const failing = failedAt(graph);
  const service = services.find((node) => node.name === failing) ?? services.find((node) => !nodeApplied(node.outcome));
  const terminal = terminalMessage(deployment, graph);
  useForgetOverSession(params.organizationSlug, deployment.status === "failed" ? terminal?.title : undefined);
  const needsSource = deployment.outcome?.type === "not_executed" ? deployment.outcome.needs_upload : [];
  const { at, started, ended } = admission(deployment);
  const byline = deploymentByline(deployment, service?.name);
  const status = deployment.status === "failed" && failing ? `Failed at ${failing}` : deploymentStatusLabel(deployment);
  const segments = [
    { color: "bg-success", count: graph.done },
    { color: "bg-destructive", count: graph.nodes.filter((node) => node.light === "failed").length },
    { color: "bg-info", count: deployment.in_flight ? graph.nodes.filter(working).length : 0 },
  ];

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-start gap-2">
        <Link {...nodeDestination(params.organizationSlug, params, search.origin)}
          className={buttonVariants({ variant: "ghost", size: "icon-sm" })} aria-label="Back to Architecture" title="Back to Architecture">
          <ArrowLeftIcon />
        </Link>
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="flex min-w-0 items-center gap-2 [&_svg]:size-4">
            <DeploymentStatusIcon status={deploymentLight(deployment)} />
            <h1 className="truncate text-2xl font-semibold">
              {deployment.message ? `${deploymentLabel(deployment)} · ${deployment.message}` : `Deployment ${deploymentLabel(deployment)}`}
            </h1>
          </span>
          <p role="status" className="truncate text-sm">
            {status}
            {deployment.in_flight && graph.total ? <span className="tabular-nums">{` · ${graph.done} of ${graph.total}`}</span> : null}
            {/* One that ended as it started has no duration to show. */}
            {started && ended?.getTime() !== started.getTime() ? (
              <span className="text-muted-foreground tabular-nums">
                {" · "}{ended ? formatDuration((ended.getTime() - started.getTime()) / 1000) : <RunningTime from={started} />}
              </span>
            ) : null}
            {storage ? <span className="text-muted-foreground">{` · ${storage}`}</span> : null}
          </p>
          <p className="truncate text-xs text-muted-foreground">
            {byline}{byline ? " · " : null}
            <Link to={VERSIONS_ROUTE_TO} params={params} search={{ revision: deployment.saved }}
              className="underline-offset-4 hover:underline">Version #{deployment.saved}</Link>
            {at ? <>{" · "}<RelativeTime date={at} /></> : null}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-3">
          <StoreDeploymentActions deployment={deployment} storage={storage} noServers={noServers} search={search} onCancel={onCancel} />
        </div>
      </div>
      {graph.total ? (
        <div aria-hidden className="flex h-1 overflow-hidden rounded-full bg-muted">
          {segments.map(({ color, count }) => count ? <span key={color} className={color} style={{ width: `${(count / graph.total) * 100}%` }} /> : null)}
        </div>
      ) : null}
      {terminal ? (
        <Alert variant={deployment.status === "failed" ? "destructive" : "default"}>
          {deployment.status === "failed" ? <CircleXIcon /> : <CircleSlashIcon />}
          <AlertTitle className="break-words">{terminal.title}</AlertTitle>
          <AlertDescription>
            {terminal.next}
            {needsSource.length ? (
              <div className="flex flex-wrap gap-2 pt-1">
                {/* A Service with nothing to run: the way on is giving it an image, in its drawer. */}
                {needsSource.flatMap((name) => services.filter((node) => node.name === name)).map((node) => (
                  <Button key={node.id} size="sm" variant="outline" nativeButton={false}
                    render={<Link to={ENVIRONMENT_SERVICE_ROUTE_TO} params={{ ...params, serviceId: node.id }} />}>
                    Add an image to {node.name}
                  </Button>
                ))}
              </div>
            ) : null}
          </AlertDescription>
        </Alert>
      ) : null}
    </div>
  );
}

/** Redeploy ships what the Deployment froze, so copy changes staged since then wait for the next Deploy. */
export function RedeployAction({ copiesWait, pending, onRedeploy }: { copiesWait: boolean; pending: boolean; onRedeploy: () => void }) {
  return (
    <>
      {copiesWait ? <span className="text-xs text-muted-foreground">Copies wait for Deploy</span> : null}
      <Button size="sm" variant="outline" disabled={pending} onClick={onRedeploy}>
        {pending ? <Spinner data-icon="inline-start" /> : null}
        Redeploy
      </Button>
    </>
  );
}

/** The Volumes a redeploy accepts losing, at the version the Store asked about (none before it asked). */
type Acceptance = { accept: readonly string[]; version: string | null };

/**
 * The action a Deployment's status allows, one at a time so the header fits a phone: a queued one's Cancel waits in ⋮.
 * Whoever admitted it, CLI or dashboard: they share one queue per Environment.
 */
function StoreDeploymentActions({ deployment, storage, noServers, search, onCancel }: {
  deployment: DeploymentView; storage: string | null; noServers: boolean; search: RunSearch; onCancel: () => void;
}) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  const writer = useStoreWriter(params.organizationSlug);
  const [cancelOpen, setCancelOpen] = useState(false);
  const [rollbackOpen, setRollbackOpen] = useState(false);
  const [redeploying, setRedeploying] = useState(false);
  const [starting, setStarting] = useState(false);
  // What it rolls back as the Store last said, once that changed after the page loaded.
  const [fresh, setFresh] = useState<readonly number[] | null>(null);
  const [loss, setLoss] = useState<VolumeLossCheck | null>(null);
  const lossOf = useVolumeLossCheck(params.organizationSlug);
  const { primary, cancelInMenu } = deploymentActions(deployment, noServers);
  const waiting = deployment.status === "waiting_for_ci";
  const rollsBack = fresh ?? deployment.rolls_back;
  const rollback = rollbackConfirm({ number: deployment.number, rolls_back: [...rollsBack] });
  const copiesWait = useCopiesWait(params.organizationSlug, useLoaderData({ from: ENVIRONMENT_ROUTE_FROM }).environmentId);

  /**
   * This modal is the person's consent to roll back exactly what it named, so no Approval asks again; the Store refuses
   * when that changed, and the modal asks again. Deleting data a newer Deployment brought back asks by name. Resolves
   * with the Volume loss to ask about, if any.
   */
  async function redeploy(acceptance: Acceptance = { accept: [], version: null }): Promise<VolumeLossCheck | null> {
    const id = crypto.randomUUID();
    setRedeploying(true);
    try {
      await writer.commit({
        command: "admit", admit: "retry", id, deployment: deployment.id, rolls_back: [...rollsBack],
        version: acceptance.version, accept_volume_loss: [...acceptance.accept],
      }, ["confirmation_required"]);
      void navigate(deploymentDestination(params, id, { job: search.job, origin: search.origin }));
      return null;
    } catch (error) {
      if (!(error instanceof StoreRefused)) return null;
      const check = lossOf(error);
      if (check) return check;
      const now = freshRollback(error);
      if (now) {
        setFresh(now);
        if (now.length > 0) setRollbackOpen(true);
        else toast("It rolls nothing back now. Redeploy again.");
      }
      return null;
    } finally {
      setRedeploying(false);
    }
  }

  async function confirmed() {
    setLoss(await redeploy());
  }

  async function start() {
    setStarting(true);
    await writer.commit({ command: "start", deployment: deployment.id }).catch(() => undefined);
    setStarting(false);
  }

  // Deploy now starts a queued one while nothing else runs.
  const buttons = {
    add_server: <Button size="sm" nativeButton={false} render={<Link to="/cloud/$organizationSlug/~/servers" params={params} />}>Add a server</Button>,
    redeploy: (
      <RedeployAction copiesWait={copiesWait} pending={redeploying}
        onRedeploy={() => (rollback ? setRollbackOpen(true) : void confirmed())} />
    ),
    start: (
      <Button size="sm" variant="outline" disabled={starting} onClick={() => void start()}>
        {starting ? <Spinner data-icon="inline-start" /> : null}
        Deploy now
      </Button>
    ),
    cancel: <Button size="sm" variant="outline" onClick={() => setCancelOpen(true)}>Cancel</Button>,
  } satisfies Record<DeploymentAction, ReactNode>;

  return (
    <>
      {primary ? buttons[primary] : null}
      {cancelInMenu ? (
        <DropdownMenu>
          <DropdownMenuTrigger render={<Button variant="ghost" size="icon" aria-label="Deployment actions" title="Deployment actions" />}>
            <MoreVerticalIcon />
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-auto">
            <DropdownMenuItem onClick={() => setCancelOpen(true)}>Cancel deployment…</DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenu>
      ) : null}
      {rollback ? (
        <AlertDialog open={rollbackOpen} onOpenChange={setRollbackOpen}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>{rollback.title}</AlertDialogTitle>
              <AlertDialogDescription>{rollback.body}</AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <Button onClick={() => {
                setRollbackOpen(false);
                void confirmed();
              }}>Roll back</Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      ) : null}
      <DeletionDialog
        open={loss !== null}
        onOpenChange={(open) => { if (!open) setLoss(null); }}
        title="Deletes data"
        place={`${deployment.environment.project}/${deployment.environment.name}`}
        confirmLabel={rollback ? "Roll back" : "Redeploy"}
        items={loss?.items}
        callbacks={{
          load: () => Promise.resolve(loss ?? { items: [], evidence: { accept: [], version: "" }, losesWrites: false }),
          // Servers holding more by now: the Store asks again, and so does the dialog.
          confirm: async (evidence) => (await redeploy(evidence)) ?? undefined,
        }}
      />
      <AlertDialog open={cancelOpen} onOpenChange={setCancelOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{waiting ? "Cancel this push?" : "Cancel deployment?"}</AlertDialogTitle>
            <AlertDialogDescription>
              {waiting ? "It won't deploy."
                : storage ? "The step under way finishes first. The rest waits for your next deploy."
                : deployment.status === "queued"
                ? "It leaves the queue and never runs."
                : "It stops at its next step. What it already changed stays until the next Deploy."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{waiting ? "Keep waiting" : "Keep deploying"}</AlertDialogCancel>
            <Button variant="destructive" onClick={() => {
              setCancelOpen(false);
              onCancel();
            }}>{waiting ? "Cancel push" : "Cancel deployment"}</Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
