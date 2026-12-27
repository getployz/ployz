import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { listNames } from "#/lib/plural";
import { shortSha } from "#/lib/short-sha";
import { cn } from "#/lib/utils";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { formatRelativeTime } from "#/utils/relative-time";
import { type BranchRule, signEnd } from "../deploy-on-push";
import { pushedServicesQueryOptions } from "../deploy-on-push.queries";
import type { LastPush } from "../deploy-on-push.server";
import { turnOffDeployOnPushServerFn } from "../live-cluster.functions";
import { useFleet, useLiveCluster } from "../live-cluster-provider";
import { branchRulesQuery } from "../live-cluster.queries";

const useOffered = (organizationSlug: string) => useQuery(organizationStateQueryOptions(organizationSlug)).data?.addFromGithub === true;

function lastWords({ state, commit, reason, at }: LastPush): string {
  const push = commit === null ? "Last push" : `Last push (${shortSha(commit)})`;
  const ago = at === null ? "" : ` ${formatRelativeTime(new Date(at))}`;
  switch (state) {
    case "waiting": return "A push is waiting to build.";
    case "building": return commit === null ? "Building." : `Building ${shortSha(commit)}.`;
    case "live": return [`${push} went live${ago}.`, reason].filter((line) => line !== null).join(" ");
    case "unchanged": return `${push} changed nothing.`;
    case "failed": return `${push} failed${ago}. ${reason ?? ""}`.trimEnd();
    case "unknown": return reason ?? `${push} ended without a result.`;
  }
}

function LastPushLine({ last, service }: { last: LastPush; service?: string }) {
  return (
    <p className={cn("text-xs wrap-anywhere", last.state === "failed" ? "text-destructive" : "text-muted-foreground")}>
      {service === undefined ? null : `${service}: `}{lastWords(last)}
    </p>
  );
}

const Source = ({ repository, branch }: Pick<BranchRule, "repository" | "branch">) =>
  <span className="font-mono text-xs wrap-anywhere">{repository} {branch}</span>;

const stillDeploys = (servers: ReadonlyArray<string>) => `${listNames([...servers])} still ${servers.length === 1 ? "deploys" : "deploy"} each push`;

/** Whether pushes deploy, only as the Servers answered it. */
function RuleState({ rule, settled }: { rule: BranchRule; settled: boolean }) {
  const { ended, on, silent, services } = rule;
  if (!ended) return <p className="text-sm">Each push to <Source {...rule} /> deploys {listNames([...services])}.</p>;
  if (on.length > 0) return <p className="text-sm text-warning">Turned off, but {stillDeploys(on)} to <Source {...rule} />.</p>;
  if (!settled && silent.length > 0) return <p className="text-sm text-muted-foreground">Asking {listNames([...silent])} about <Source {...rule} />.</p>;
  return (
    <>
      <p className="text-sm text-muted-foreground">Off for <Source {...rule} />.</p>
      {silent.length > 0 ? <p className="text-xs text-warning">{listNames([...silent])} didn't answer. It turns off there once {silent.length === 1 ? "it's" : "they're"} back.</p> : null}
    </>
  );
}

/**
 * Turn a branch off with the person's passkey. Cloud carries what they signed; whether it is off is then read from each
 * Server, so nothing here takes Cloud's word for it.
 */
function TurnOff({ rule, settled, service }: { rule: BranchRule; settled: boolean; service?: string }) {
  const { organizationSlug } = useLiveCluster();
  const fleet = useFleet();
  const queryClient = useQueryClient();
  const [asking, setAsking] = useState(false);
  const source = `${rule.repository} ${rule.branch}`;
  const turnOff = useMutation({
    mutationFn: async () => {
      const install = JSON.stringify(await signEnd(rule));
      const missed = await turnOffDeployOnPushServerFn({ data: { organizationSlug, install } });
      const held = await queryClient.fetchQuery({ ...branchRulesQuery(fleet, rule.namespace), staleTime: 0 });
      const now = held.rules.find((one) => one.rule === rule.rule);
      const reasons = missed.filter(({ machine }) => fleet?.servers.some(({ id, name }) => id === machine && now?.on.includes(name)));
      return { on: now?.on ?? [], silent: now?.silent ?? [], reason: reasons[0]?.message ?? null };
    },
    onSuccess: ({ on, silent }) => {
      if (on.length === 0 && silent.length === 0) toast.success(`Pushes to ${source} no longer deploy.`);
      void queryClient.invalidateQueries({ queryKey: pushedServicesQueryOptions(organizationSlug, rule.namespace, true).queryKey });
    },
  });
  const left = turnOff.data;
  const others = rule.services.filter((name) => name !== service);
  return (
    <div className="flex flex-col gap-2">
      <div>
        <Button variant="outline" size="sm" disabled={turnOff.isPending || !settled} aria-label={`Turn off deploy on push from ${source}`}
          onClick={() => {
            void import("@ployz/sdk/authority");
            setAsking(true);
          }}>
          {turnOff.isPending ? <Spinner data-icon="inline-start" /> : null}
          Turn off
        </Button>
      </div>
      {turnOff.isError ? (
        <ProblemAlert organizationSlug={organizationSlug} from="deploy"
          problem={problemOf(turnOff.error, (error) => toErrorMessage(error, "Couldn't check whether it's off. Try again."))} />
      ) : null}
      {left !== undefined && left.on.length > 0
        ? <p role="alert" className="text-sm text-destructive">{stillDeploys(left.on)}. {left.reason ?? "Try again."}</p> : null}
      <ConfirmDialog
        open={asking}
        onOpenChange={setAsking}
        title="Turn off deploy on push?"
        description={(
          <div className="flex flex-col gap-2">
            <p>Pushes to <Source {...rule} /> will no longer deploy {service ?? listNames([...rule.services])}. What runs now keeps running.</p>
            {service !== undefined && others.length > 0 ? <p>This also stops {listNames(others)}, which {others.length === 1 ? "deploys" : "deploy"} from the same branch.</p> : null}
          </div>
        )}
        actionLabel="Turn off"
        onConfirm={() => {
          setAsking(false);
          turnOff.mutate();
        }}
      />
    </div>
  );
}

function useBranchRules(namespace: string) {
  const { organizationSlug } = useLiveCluster();
  const offered = useOffered(organizationSlug);
  const rules = useQuery({ ...branchRulesQuery(useFleet(), namespace), enabled: offered });
  const pushed = useQuery(pushedServicesQueryOptions(organizationSlug, namespace, offered)).data ?? [];
  const lastOf = (rule: BranchRule, service: string) => pushed.find((one) =>
    one.service === service && one.repositoryId === rule.repositoryId && one.branch === rule.branch)?.last ?? null;
  return { offered, rules: rules.data?.rules ?? [], settled: rules.data?.fleet.settled === true, unread: rules.isError && rules.data === undefined, lastOf };
}

/** One Service's own branch in the inspector: whether pushes deploy it, how the last one went, and Turn off. */
export function ServiceDeployOnPush({ namespace, service }: { namespace: string; service: string }) {
  const { offered, rules, settled, unread, lastOf } = useBranchRules(namespace);
  const covering = rules.filter((rule) => rule.services.includes(service));
  if (!offered || (covering.length === 0 && !unread)) return null;
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold">Deploy on push</h3>
      {unread ? <p role="alert" className="text-sm text-destructive">Couldn't ask your servers whether pushes deploy {service}.</p> : null}
      {covering.map((rule) => {
        const last = lastOf(rule, service);
        return (
          <div key={rule.rule} className="flex flex-col gap-2">
            <RuleState rule={rule.ended ? rule : { ...rule, services: [service] }} settled={settled} />
            {last !== null && !rule.ended ? <LastPushLine last={last} /> : null}
            {!rule.ended || rule.on.length > 0 ? <TurnOff rule={rule} settled={settled} service={service} /> : null}
          </div>
        );
      })}
    </section>
  );
}

/** Every branch that deploys the Environment on push, above its history. */
export function EnvironmentDeployOnPush({ namespace }: { namespace: string }) {
  const { rules, settled, lastOf } = useBranchRules(namespace);
  if (rules.length === 0) return null;
  return (
    <section className="flex flex-col gap-3">
      <h2 className="text-base font-semibold">Deploy on push</h2>
      <ul className="flex flex-col gap-4">
        {rules.map((rule) => (
          <li key={rule.rule} className="flex flex-col gap-2">
            <RuleState rule={rule} settled={settled} />
            {rule.ended ? null : rule.services.map((service) => {
              const last = lastOf(rule, service);
              return last === null ? null : <LastPushLine key={service} last={last} service={rule.services.length > 1 ? service : undefined} />;
            })}
            {!rule.ended || rule.on.length > 0 ? <TurnOff rule={rule} settled={settled} /> : null}
          </li>
        ))}
      </ul>
    </section>
  );
}

/** What Cloud can say of a Service's branch before this visit connects. Nothing here says a branch is off. */
export function PushedHint({ organizationSlug, namespace, service }: { organizationSlug: string; namespace: string; service: string }) {
  const offered = useOffered(organizationSlug);
  const pushed = useQuery(pushedServicesQueryOptions(organizationSlug, namespace, offered)).data ?? [];
  return pushed.filter((one) => one.service === service).map((one) => (
    <span key={`${one.repositoryId} ${one.branch}`} className="flex basis-full flex-col gap-1">
      <span>Each push to <Source {...one} /> deploys it.</span>
      {one.last === null ? null : <span className={cn("wrap-anywhere", one.last.state === "failed" && "text-destructive")}>{lastWords(one.last)}</span>}
    </span>
  ));
}
