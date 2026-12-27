import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { use, useState } from "react";
import { toast } from "sonner";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { listNames } from "#/lib/plural";
import { shortSha } from "#/lib/short-sha";
import { cn } from "#/lib/utils";
import { isBuiltImage } from "#/modules/drafts/staged-source";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { formatRelativeTime } from "#/utils/relative-time";
import { DeployContext } from "../deploy-context";
import { type BranchRule, signEnd } from "../deploy-on-push";
import { pushedServicesQueryOptions } from "../deploy-on-push.queries";
import type { LastPush } from "../deploy-on-push.server";
import { turnOffDeployOnPushServerFn } from "../live-cluster.functions";
import { useFleet, useLiveCluster, useLiveNamespace } from "../live-cluster-provider";
import { branchRulesQuery } from "../live-cluster.queries";

const useOffered = (organizationSlug: string) => useQuery(organizationStateQueryOptions(organizationSlug)).data?.addFromGithub === true;

function lastWords({ state, commit, reason, at }: LastPush): string {
  const push = commit === null ? "Last push" : `Last push (${shortSha(commit)})`;
  const ago = at === null ? "" : ` ${formatRelativeTime(new Date(at))}`;
  switch (state) {
    case "waiting": return "A push is waiting to build.";
    case "building": return commit === null ? "Building." : `Building ${shortSha(commit)}.`;
    case "live": return [`${push} went live${ago}.`, reason].filter((line) => line !== null).join(" ");
    case "unchanged": return [`${push} changed nothing.`, reason].filter((line) => line !== null).join(" ");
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
const onceBack = (servers: ReadonlyArray<string>) => `once ${servers.length === 1 ? "it's" : "they're"} back`;

/** Whether a branch has a line: a finished turn-off has none, and one still waited on only once every Server had its chance to answer. */
const hasLine = ({ state }: BranchRule, settled: boolean) =>
  state.kind === "on" || (state.kind === "turning_off" && (settled || state.on.length > 0));

/** Whether pushes deploy, only as the Servers answered it. */
function RuleState({ rule }: { rule: BranchRule }) {
  const { state, services } = rule;
  if (state.kind === "off") return null;
  if (state.kind === "on") return <p className="text-sm">Each push to <Source {...rule} /> deploys {listNames([...services])}.</p>;
  if (state.on.length > 0) return <p className="text-sm text-warning">Turned off, but {stillDeploys(state.on)} to <Source {...rule} />.</p>;
  return (
    <p className="text-sm text-warning">
      Turning off for <Source {...rule} />. {listNames([...state.silent])} didn't answer. It turns off there {onceBack(state.silent)}.
    </p>
  );
}

/** Why Servers still deploy a branch someone just turned off, or null when its own line says all there is. */
function whyStillOn(before: BranchRule, { state, generation }: BranchRule, reason: string | null): string | null {
  if (state.kind === "off") return null;
  if (state.kind === "on" && generation > before.generation) return "Someone turned this on again, so it's still on.";
  if (state.on.length > 0) return `${stillDeploys(state.on)}. ${reason ?? "Try again."}`;
  if (state.kind === "turning_off") return null;
  return `${listNames([...state.silent])} didn't answer, so pushes still deploy there. Turn it off again ${onceBack(state.silent)}.`;
}

/** What a tap asks for: the person's signature, then Cloud to carry it, whose answer says why a Server refused and nothing more. */
type Tap = {
  readonly sign: typeof signEnd;
  readonly turnOffServerFn: (sent: { data: { organizationSlug: string; install: string } }) => Promise<ReadonlyArray<{ readonly machine: string; readonly message: string }>>;
};
const TAP: Tap = { sign: signEnd, turnOffServerFn: (sent) => turnOffDeployOnPushServerFn(sent) };

const canTurnOff = ({ state }: BranchRule) => state.kind === "on" || (state.kind === "turning_off" && state.on.length > 0);

/**
 * Turn a branch off with the person's passkey. Cloud carries what they signed; whether it is off is then read from each
 * Server, so nothing here takes Cloud's word for it.
 */
function TurnOff({ rule, settled, service, tap = TAP }: { rule: BranchRule; settled: boolean; service?: string; tap?: Tap }) {
  const { organizationSlug } = useLiveCluster();
  const fleet = useFleet();
  const queryClient = useQueryClient();
  const [asking, setAsking] = useState(false);
  const source = `${rule.repository} ${rule.branch}`;
  const turnOff = useMutation({
    mutationFn: async () => {
      const install = JSON.stringify(await tap.sign(rule));
      const missed = await tap.turnOffServerFn({ data: { organizationSlug, install } });
      const query = branchRulesQuery(fleet, rule.namespace);
      const begunBeforeTheEnd = { queryKey: query.queryKey };
      await queryClient.cancelQueries(begunBeforeTheEnd);
      const { rules } = await queryClient.fetchQuery({ ...query, staleTime: 0 });
      const now = rules.find((one) => one.rule === rule.rule) ?? rule;
      const { state } = now;
      const refused = missed.find(({ machine }) => state.kind !== "off" && fleet?.servers.some(({ id, name }) => id === machine && state.on.includes(name)));
      return { now, why: whyStillOn(rule, now, refused?.message ?? null) };
    },
    onSuccess: ({ now }) => {
      if (now.state.kind === "off") toast.success(`Pushes to ${source} no longer deploy.`);
      void queryClient.invalidateQueries({ queryKey: pushedServicesQueryOptions(organizationSlug, rule.namespace, true).queryKey });
    },
  });
  const why = turnOff.data?.why ?? null;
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
      {why === null ? null : <p role="alert" className="text-sm text-destructive wrap-anywhere">{why}</p>}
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

/**
 * The branch Turn on brings `service` back to: the last to deploy it, once no Server is known to any more, while it is in
 * `builds`, the Services that run a build. The signed draft picks the branch's Services by the same rule.
 */
function endedFor(rules: ReadonlyArray<BranchRule>, service: string, builds: ReadonlySet<string>): BranchRule | null {
  const naming = rules.filter((rule) => rule.services.includes(service));
  if (!builds.has(service) || naming.some(canTurnOff)) return null;
  const last = [...naming].sort((left, right) => right.issuedAt - left.issuedAt)[0];
  if (last === undefined) return null;
  const from = last.runsBuildOf.get(service);
  return from === undefined || endedFor(rules, from, builds)?.rule === last.rule ? last : null;
}

/** The review a person signs to deploy a branch on each push again, for every Service that turning it off stopped. */
function TurnOn({ rule: { rule, repositoryId, repository, branch }, settled }: { rule: BranchRule; settled: boolean }) {
  const deploy = use(DeployContext);
  return (
    <div>
      <Button variant="outline" size="sm" disabled={!settled || deploy === null || deploy.connecting || deploy.pending} aria-label={`Turn on deploy on push from ${repository} ${branch}`}
        onClick={() => deploy?.turnOn({ rule, repositoryId, branch })}>
        Turn on
      </Button>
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
  const settled = rules.data?.fleet.settled === true;
  const every = rules.data?.rules ?? [];
  return { offered, every, rules: every.filter((rule) => hasLine(rule, settled)), settled, unread: rules.isError && rules.data === undefined, lastOf };
}

/** One Service's own branch in the inspector: whether pushes deploy it, how the last one went, and Turn off. */
export function ServiceDeployOnPush({ namespace, service, tap }: { namespace: string; service: string; tap?: Tap }) {
  const { offered, every, rules, settled, unread, lastOf } = useBranchRules(namespace);
  const covering = rules.filter((rule) => rule.services.includes(service));
  const installed = useLiveNamespace(namespace).data?.installed ?? [];
  const ended = endedFor(every, service, new Set(installed.filter(({ container }) => isBuiltImage(container.image)).map(({ name }) => name)));
  if (!offered || (covering.length === 0 && ended === null && !unread)) return null;
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold">Deploy on push</h3>
      {unread ? <p role="alert" className="text-sm text-destructive">Couldn't ask your servers whether pushes deploy {service}.</p> : null}
      {covering.map((rule) => {
        const last = lastOf(rule, service);
        return (
          <div key={rule.rule} className="flex flex-col gap-2">
            <RuleState rule={{ ...rule, services: [service] }} />
            {last !== null && rule.state.kind === "on" ? <LastPushLine last={last} /> : null}
            {canTurnOff(rule) ? <TurnOff rule={rule} settled={settled} service={service} tap={tap} /> : null}
          </div>
        );
      })}
      {ended === null ? null : <TurnOn rule={ended} settled={settled} />}
    </section>
  );
}

/** Every branch that deploys the Environment on push, or that a Server hasn't confirmed off, above its history. */
export function EnvironmentDeployOnPush({ namespace }: { namespace: string }) {
  const { rules, settled, lastOf } = useBranchRules(namespace);
  if (rules.length === 0) return null;
  return (
    <section className="flex flex-col gap-3">
      <h2 className="text-base font-semibold">Deploy on push</h2>
      <ul className="flex flex-col gap-4">
        {rules.map((rule) => (
          <li key={rule.rule} className="flex flex-col gap-2">
            <RuleState rule={rule} />
            {rule.state.kind !== "on" ? null : rule.services.map((service) => {
              const last = lastOf(rule, service);
              return last === null ? null : <LastPushLine key={service} last={last} service={rule.services.length > 1 ? service : undefined} />;
            })}
            {canTurnOff(rule) ? <TurnOff rule={rule} settled={settled} /> : null}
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
