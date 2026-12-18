import { type ReactNode, useCallback, useEffect, useId, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CheckIcon, XIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Separator } from "#/components/ui/separator";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { cn } from "#/lib/utils";
import { clusterNameProblem } from "#/modules/cluster-name/cluster-name";
import type { ClusterNameControl } from "#/modules/cluster-name/cluster-name.hooks";
import { useRoleGate } from "#/modules/organization/members.queries";
import type { TrafficPlanControl } from "#/modules/organization-setup/organization-setup.hooks";
import type { TrafficPlan } from "#/modules/organization-setup/organization-setup";
import { TrafficPlanPicker, useTunnelTokenMissing } from "#/modules/organization-setup/traffic-plan-picker";
import { type InstallCode, INSTALL_CODE_SERVERS_MAX, installCodeLines, type InstallCodeProgress, type InstallStep, installStep } from "./install-code";
import { installCodeProgressQueryOptions } from "./install-code.queries";
import { MissingKey } from "./copy-block";
import { pendingJoinsQueryOptions } from "./passkey-join.queries";
import { JoinApprovalAction } from "./join-approval";
import type { PendingJoin } from "./join-refusal";
import { REPLACE_DOCKER, type SetupFailure } from "./setup-failure";
import { ADD_SERVERS_REFUSED, useKeepInstallCode, useMintInstallCode } from "./use-install-line";

export function InstallCommand({ organizationSlug, cluster }: {
  organizationSlug: string;
  /** The Cluster's choices, for the line that founds it. Null once a Server is in. */
  cluster: { readonly name: ClusterNameControl; readonly traffic: TrafficPlanControl } | null;
}) {
  const gate = useRoleGate(organizationSlug, "servers:add", ADD_SERVERS_REFUSED);
  const mint = useMintInstallCode(organizationSlug);
  const [servers, setServers] = useState(1);
  const plan = cluster?.traffic.plan ?? null;
  const tokenMissing = useTunnelTokenMissing(organizationSlug, plan);
  const { mutate } = mint;
  const allowed = gate.allowed && !tokenMissing;
  const tunnel = plan?.kind === "tunnel";
  const [minted, setMinted] = useState<Awaited<ReturnType<typeof mint.mutateAsync>>>();
  const [cloudInit, setCloudInit] = useState(false);
  const [hostDefaults, setHostDefaults] = useState(false);
  const [showOptions, setShowOptions] = useState(false);
  const remint = useCallback((count: number, resume = false) => mutate({ servers: count, resume }, { onSuccess: setMinted }), [mutate]);
  const [resume, setResume] = useState(true);
  const asked = useRef<string | null>(null);

  useEffect(() => {
    const ask = `${servers}:${resume}`;
    if (!allowed || asked.current === ask) return;
    asked.current = ask;
    remint(servers, resume);
  }, [allowed, remint, servers, resume]);

  const remintOnceSaved = (saving: Promise<void>) => saving.then(() => remint(servers));
  const picking = cluster === null ? null : {
    ...cluster,
    traffic: {
      ...cluster.traffic,
      choose: (next: TrafficPlan, token?: string) => remintOnceSaved(cluster.traffic.choose(next, token)),
      chooseTunnel: (choice: { readonly token: string; readonly zone: string }) => remintOnceSaved(cluster.traffic.chooseTunnel(choice)),
    },
  };

  const copied = () => {
    if (cluster !== null && plan === null) void cluster.traffic.choose({ kind: "public" }).catch(() => undefined);
  };

  if (gate.reason === ADD_SERVERS_REFUSED) return <p className="text-sm text-muted-foreground">{ADD_SERVERS_REFUSED}</p>;
  const options = (
    <Options organizationSlug={organizationSlug} cluster={picking} servers={servers} onServers={(count) => { setResume(false); setServers(count); }} />
  );
  if (tokenMissing) {
    return (
      <div className="flex flex-col gap-3">
        <p role="status" className="text-sm text-muted-foreground">Paste your Cloudflare token again, or use public ports.</p>
        {options}
      </div>
    );
  }
  if (minted === undefined || mint.isError) {
    return mint.isError ? <Button variant="outline" className="w-fit" onClick={() => remint(servers, true)}>Try again</Button> : <Skeleton className="h-11 w-full" />;
  }
  if (minted.kind !== "code") return <MissingKey organizationSlug={organizationSlug} installKey={minted} />;
  return (
    <MintedCode
      organizationSlug={organizationSlug}
      code={minted}
      stale={mint.isPending || (cluster !== null && minted.ingressClosed !== tunnel)}
      founding={cluster !== null}
      cloudInit={cloudInit}
      onCloudInit={setCloudInit}
      hostDefaults={hostDefaults}
      onHostDefaults={setHostDefaults}
      options={showOptions ? options : null}
      onOptions={() => setShowOptions(!showOptions)}
      onCopied={copied}
    />
  );
}

function MintedCode({ organizationSlug, code, stale, founding, cloudInit, onCloudInit, hostDefaults, onHostDefaults, options, onOptions, onCopied }: {
  organizationSlug: string;
  code: InstallCode;
  stale: boolean;
  founding: boolean;
  cloudInit: boolean;
  onCloudInit: (cloudInit: boolean) => void;
  hostDefaults: boolean;
  onHostDefaults: (hostDefaults: boolean) => void;
  options: ReactNode;
  onOptions: () => void;
  onCopied: () => void;
}) {
  const keep = useKeepInstallCode(organizationSlug);
  const progress = useQuery(installCodeProgressQueryOptions(organizationSlug, code.id)).data;
  const id = useId();
  const lines = installCodeLines(code, { hostDefaults });
  const fixed = installCodeLines(code, { hostDefaults, replaceDocker: true });
  const kept = () => {
    keep.mutate(code.id);
    onCopied();
  };
  return (
    <div className="flex flex-col gap-3">
      <CommandLine value={cloudInit ? lines.cloudInit : lines.shell} multiline={cloudInit} stale={stale} onCopied={kept} />
      {cloudInit ? (
        <Field orientation="horizontal">
          <Checkbox id={id} checked={hostDefaults} onCheckedChange={onHostDefaults} />
          <FieldLabel htmlFor={id}>Turn on security updates and add 2 GB of swap</FieldLabel>
        </Field>
      ) : null}
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <p className="text-sm text-muted-foreground">{reach(code, progress)}</p>
        <div className="flex items-center">
          <Button variant="ghost" size="sm" onClick={() => onCloudInit(!cloudInit)}>{cloudInit ? "Use shell" : "Use cloud-init"}</Button>
          <Button variant="ghost" size="sm" aria-expanded={options !== null} onClick={onOptions}>Options</Button>
        </div>
      </div>
      {options}
      <Separator />
      <Timeline organizationSlug={organizationSlug} progress={progress} founding={founding} replaceDockerLine={cloudInit ? fixed.cloudInit : fixed.shell} />
      {founding && code.ingressClosed ? <p className="text-sm text-muted-foreground">Keep this tab open until your server joins.</p> : null}
    </div>
  );
}

function reach(code: InstallCode, progress: InstallCodeProgress | undefined) {
  const until = new Date(code.expiresAt).toLocaleString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" });
  if (code.servers === 1) return "Works for one server, for 24 hours";
  const left = code.servers - (progress?.claimed ?? 0);
  return left === code.servers ? `Works for ${code.servers} servers, for 24 hours` : `${left} of ${code.servers} servers left, until ${until}`;
}

function CommandLine({ value, multiline, stale, onCopied }: { value: string; multiline: boolean; stale: boolean; onCopied: () => void }) {
  return (
    <div className={cn("flex items-start gap-2 rounded-md border bg-muted p-2 pl-3 transition-opacity", stale && "opacity-50")} aria-busy={stale}>
      <pre className="ph-no-capture min-w-0 flex-1 py-1 font-mono text-sm text-foreground" onCopy={onCopied}>
        <code className="whitespace-pre-wrap break-words">
          {multiline ? null : <span className="select-none text-muted-foreground">$ </span>}
          {value}
        </code>
      </pre>
      <CopyButton value={value} variant="ghost" disabled={stale} onCopied={onCopied} />
    </div>
  );
}

function Options({ organizationSlug, cluster, servers, onServers }: {
  organizationSlug: string;
  cluster: { readonly name: ClusterNameControl; readonly traffic: TrafficPlanControl } | null;
  servers: number;
  onServers: (servers: number) => void;
}) {
  const id = useId();
  const operate = useRoleGate(organizationSlug, "servers:operate");
  const [count, setCount] = useState(String(servers));
  const commit = () => {
    const wanted = Number(count);
    if (Number.isInteger(wanted) && wanted >= 1 && wanted <= INSTALL_CODE_SERVERS_MAX) onServers(wanted);
    else setCount(String(servers));
  };
  return (
    <div className="flex min-w-0 flex-col gap-4 rounded-lg border p-3">
      <Field>
        <FieldLabel htmlFor={id}>Servers</FieldLabel>
        <Input
          id={id}
          type="number"
          inputMode="numeric"
          min={1}
          max={INSTALL_CODE_SERVERS_MAX}
          value={count}
          className="max-w-24"
          onChange={(event) => setCount(event.target.value)}
          onBlur={commit}
          onKeyDown={(event) => { if (event.key === "Enter") commit(); }}
        />
        <FieldDescription>Up to {INSTALL_CODE_SERVERS_MAX}.</FieldDescription>
      </Field>
      {cluster === null ? null : (
        <>
          <ClusterNameField name={cluster.name} disabled={!operate.allowed} />
          <TrafficPlanPicker organizationSlug={organizationSlug} traffic={cluster.traffic} disabled={!operate.allowed} />
        </>
      )}
    </div>
  );
}

const STEPS: readonly { readonly step: InstallStep; readonly label: string; readonly waiting?: string }[] = [
  { step: "connected", label: "Server connected", waiting: "Waiting for your server" },
  { step: "installing", label: "Installing Ployz" },
  { step: "cluster", label: "Starting your cluster" },
  { step: "online", label: "Online" },
];

const PENDING_JOIN_POLL_MS = 5_000;

const STALL_MS = 3 * 60_000;
const STALL_CONNECTED_MS = 20 * 60_000;

function Timeline({ organizationSlug, progress, founding, replaceDockerLine }: {
  organizationSlug: string;
  progress: InstallCodeProgress | undefined;
  founding: boolean;
  replaceDockerLine: string;
}) {
  const all = progress?.servers ?? [];
  const claimed = all.filter((candidate) => !candidate.joined && candidate.machineId !== null);
  const waiting = useWaitingJoin(organizationSlug, claimed.map((candidate) => candidate.machineId));
  const server = all.find((candidate) => waiting !== null && candidate.machineId === waiting.join.machine.id)
    ?? [...all].reverse().find((candidate) => !candidate.joined) ?? all.at(-1);
  const failure = waiting === null ? server?.failure ?? null : null;
  const at = failure === null ? installStep(server) : failure.step === "install" ? "installing" : "cluster";
  const current = at === null ? 0 : STEPS.findIndex(({ step }) => step === at);
  const joined = all.filter((candidate) => candidate.joined).length;
  const awaitingServer = failure === null && waiting === null && at !== "online";
  const stalled = useStalled(awaitingServer, at);
  return (
    <div className="flex flex-col gap-2">
      {all.length > 1 ? <p className="text-sm text-muted-foreground">{joined} of {all.length} joined</p> : null}
      <ol className="flex flex-col">
        {STEPS.map(({ step, label, waiting: idle }, index) => {
          const done = index < current || at === "online";
          const active = index === current && !done;
          if (step === "cluster" && active && waiting !== null) return <ApproveStep key={waiting.join.machine.id} organizationSlug={organizationSlug} pending={waiting} />;
          const shown = step === "cluster" && !founding ? "Joining your cluster" : active && idle !== undefined ? idle : label;
          if (active && failure !== null) {
            return <FailedStep key={`${step}-${failure.at}`} label={shown} failure={failure} replaceDocker={failure.fix === REPLACE_DOCKER ? replaceDockerLine : null} />;
          }
          return (
            <li key={step} className="flex items-center gap-3 py-1 text-sm">
              <span className="flex size-4 items-center justify-center" aria-hidden>
                {done ? <CheckIcon className="size-3.5 text-success" /> : active ? <Spinner className="size-3.5" /> : <span className="size-1.5 rounded-full border border-muted-foreground" />}
              </span>
              <span className={cn(!done && !active && "text-muted-foreground")}>{shown}</span>
              {step === "online" && done && server?.name ? <span className="ml-auto font-mono text-xs text-muted-foreground">{server.name}</span> : null}
            </li>
          );
        })}
      </ol>
      {stalled ? (
        <p role="status" className="text-sm text-muted-foreground animate-in fade-in-0 duration-300">
          Still waiting? The server needs root, Linux and outbound HTTPS.
        </p>
      ) : null}
    </div>
  );
}

function useStalled(awaitingServer: boolean, step: InstallStep | null) {
  const [stalled, setStalled] = useState(false);
  useEffect(() => {
    setStalled(false);
    if (!awaitingServer) return;
    const timer = setTimeout(() => setStalled(true), step === null ? STALL_MS : STALL_CONNECTED_MS);
    return () => clearTimeout(timer);
  }, [awaitingServer, step]);
  return stalled;
}

const HEADLINE_MAX = 160;

function headline({ error, blockers }: SetupFailure) {
  if (blockers.length > 1) return `${blockers.length} things to fix before this server can join`;
  const first = (blockers[0]?.message ?? error).trim().split("\n", 1)[0] ?? "";
  return first.length > HEADLINE_MAX ? `${first.slice(0, HEADLINE_MAX).trimEnd()}…` : first;
}

function FailedStep({ label, failure, replaceDocker }: { label: string; failure: SetupFailure; replaceDocker: string | null }) {
  const [expanded, setExpanded] = useState(false);
  const shown = headline(failure);
  const full = (failure.blockers.length === 1 ? failure.blockers[0]?.message ?? "" : failure.error).trim();
  const more = failure.blockers.length <= 1 && shown !== full;
  return (
    <li className="flex flex-col gap-1 py-1 text-sm">
      <span className="flex items-center gap-3">
        <span className="flex size-4 items-center justify-center" aria-hidden>
          <XIcon className="size-3.5 text-destructive" />
        </span>
        <span>{label}</span>
      </span>
      <div className="ph-no-capture flex min-w-0 flex-col gap-1 pl-7">
        <p className="break-words">{shown}</p>
        {failure.blockers.length > 1 ? (
          <ul className="flex flex-col text-muted-foreground">
            {failure.blockers.map((blocker, index) => <li key={index} className="break-words">{blocker.message}</li>)}
          </ul>
        ) : null}
        {more && expanded ? <pre className="whitespace-pre-wrap break-words font-mono text-xs text-muted-foreground">{full}</pre> : null}
        <div className="flex flex-wrap items-center gap-x-2">
          <span className="text-muted-foreground">Run the command again on the server.</span>
          {more ? (
            <Button variant="link" size="sm" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
              {expanded ? "Show less" : "Show more"}
            </Button>
          ) : null}
        </div>
        {replaceDocker === null ? null : (
          <CopyButton value={replaceDocker} variant="outline" size="sm" className="w-fit" label="Copy command to replace Docker" showLabel />
        )}
      </div>
    </li>
  );
}

function ApproveStep({ organizationSlug, pending }: { organizationSlug: string; pending: PendingJoin }) {
  return (
    <li className="-mx-2 my-1 flex flex-wrap items-center gap-3 rounded-md bg-muted px-2 py-2 text-sm">
      <span className="flex size-4 items-center justify-center" aria-hidden>
        <span className="size-2 rounded-full bg-foreground" />
      </span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="truncate font-medium">Approve {pending.join.machine.name}</span>
        <span className="font-mono text-xs text-muted-foreground">Join code {pending.code}</span>
      </span>
      <JoinApprovalAction organizationSlug={organizationSlug} pending={pending} />
    </li>
  );
}

function useWaitingJoin(organizationSlug: string, machines: readonly (string | null)[]): PendingJoin | null {
  const claimed = machines.length > 0;
  const joins = useQuery({ ...pendingJoinsQueryOptions(organizationSlug, null), enabled: claimed, refetchInterval: claimed ? PENDING_JOIN_POLL_MS : false }).data ?? [];
  return joins.find((pending) => machines.includes(pending.join.machine.id)) ?? null;
}

function ClusterNameField({ name: control, disabled }: { name: ClusterNameControl; disabled: boolean }) {
  const id = useId();
  const hint = useId();
  const saved = control.view.name ?? "";
  const [name, setName] = useState(saved);
  const problem = clusterNameProblem(name);
  return (
    <Field>
      <FieldLabel htmlFor={id}>Cluster name</FieldLabel>
      <Input
        id={id}
        value={name}
        disabled={disabled}
        spellCheck={false}
        autoComplete="off"
        className="font-mono sm:max-w-xs"
        aria-invalid={problem !== null}
        aria-describedby={hint}
        onChange={(event) => setName(event.target.value)}
        onBlur={() => { if (problem === null && name !== saved) control.rename(name); }}
      />
      <FieldDescription id={hint} className={problem === null ? undefined : "text-destructive"}>
        {problem ?? <>Private addresses end in <span className="font-mono break-all">.{name}.ployz.internal</span>.</>}
      </FieldDescription>
    </Field>
  );
}
