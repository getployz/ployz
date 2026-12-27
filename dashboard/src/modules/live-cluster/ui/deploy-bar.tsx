import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { buildProblems, stagedCount } from "../environment-model";
import { useLiveCluster } from "../live-cluster-provider";
import type { Deploy } from "../use-deploy";
import { useStaging } from "../use-staging";

/** The bottom bar: what is staged in the inbox, Details, Discard, and the one Deploy that signs it. */
export function DeployBar({ namespace, deploy }: { namespace: string; deploy: Deploy }) {
  const { organizationSlug } = useLiveCluster();
  const { toDeploy: patch, builds, problem, stage } = useStaging(namespace);
  const count = stagedCount(patch);
  if (count === 0) return null;
  const problems = [...(problem === null ? [] : [problem]), ...buildProblems(patch, builds)];
  const discard = () => stage.mutate([
    ...Object.keys(patch.services ?? {}).map((service_id) => ({ unstage: { service_id } })),
    ...(patch.new ?? []).map((spec) => ({ drop_new: { name: spec.name } })),
  ]);
  const busy = deploy.pending || deploy.saving || deploy.connecting;
  return (
    <div className="pointer-events-auto absolute bottom-4 left-4 z-10 flex w-fit max-w-[min(32rem,calc(100%-2rem))] flex-col gap-2 rounded-lg border bg-background px-3 py-2 shadow-md">
      {deploy.problem !== null ? <ProblemAlert problem={deploy.problem} organizationSlug={organizationSlug} from="deploy" />
        : problems.length > 0 ? (
          <div role="alert" className="flex max-h-40 flex-col gap-1 overflow-y-auto text-sm wrap-anywhere text-destructive">
            {problems.map((words) => <p key={words}>{words}</p>)}
          </div>
        ) : null}
      <div className="flex items-center gap-2">
        <span className="mr-1 text-sm"><span className="font-medium text-changed-deep">Staged</span> {count === 1 ? "1 change" : `${count} changes`}</span>
        <Button variant="outline" size="sm" data-canvas-node="details" disabled={busy} onClick={deploy.openDetails}>Details</Button>
        <Button variant="outline" size="sm" disabled={deploy.pending || deploy.saving} onClick={discard}>Discard</Button>
        <Button variant="intent" size="sm" disabled={busy} onPointerEnter={deploy.warm} onPointerDown={deploy.warm} onFocus={deploy.warm} onClick={() => deploy.start()}>
          {deploy.pending || deploy.connecting ? <Spinner data-icon="inline-start" /> : null}
          Deploy
        </Button>
      </div>
    </div>
  );
}
