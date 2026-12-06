import { type ReactNode, useCallback, useEffect, useId, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CheckIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { Button } from "#/components/ui/button";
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
import { TrafficPlanPicker, useTunnelTokenMissing } from "#/modules/organization-setup/traffic-plan-picker";
import { type InstallCode, INSTALL_CODE_SERVERS_MAX, installCodeLines, type InstallCodeProgress, type InstallStep, installStep } from "./install-code";
import { installCodeProgressQueryOptions } from "./install-code.queries";
import { MissingKey } from "./copy-block";
import { pendingJoinsQueryOptions } from "./passkey-join.queries";
import { ADD_SERVERS_REFUSED, useKeepInstallCode, useMintInstallCode } from "./use-install-line";

/**
 * The card's install line: a code minted when it opens, for one Server or as many as Options says, and the newest
 * Server's progress under it. Before the first Server, `cluster` adds the Cluster's name and web traffic to Options.
 */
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
  const [showOptions, setShowOptions] = useState(false);
  const remint = useCallback((count: number) => mutate(count, { onSuccess: setMinted }), [mutate]);

  useEffect(() => {
    if (allowed) remint(servers);
  }, [allowed, remint, servers, tunnel]);

  // A first line copied before any choice founds with public ports, as the Organization's saved plan.
  const copied = () => {
    if (cluster !== null && plan === null) void cluster.traffic.choose({ kind: "public" }).catch(() => undefined);
  };

  if (gate.reason === ADD_SERVERS_REFUSED) return <p className="text-sm text-muted-foreground">{ADD_SERVERS_REFUSED}</p>;
  const options = (
    <Options organizationSlug={organizationSlug} cluster={cluster} servers={servers} onServers={setServers} />
  );
  if (tokenMissing) {
    return (
      <div className="flex flex-col gap-3">
        <p role="status" className="text-sm text-muted-foreground">Paste your Cloudflare token again, or use public ports.</p>
        {options}
      </div>
    );
  }
  if (minted === undefined) {
    return mint.isError ? <Button variant="outline" className="w-fit" onClick={() => remint(servers)}>Try again</Button> : <Skeleton className="h-11 w-full" />;
  }
  if (minted.kind !== "code") return <MissingKey organizationSlug={organizationSlug} installKey={minted} />;
  return (
    <MintedCode
      organizationSlug={organizationSlug}
      code={minted}
      stale={mint.isPending}
      founding={cluster !== null}
      cloudInit={cloudInit}
      onCloudInit={setCloudInit}
      options={showOptions ? options : null}
      onOptions={() => setShowOptions(!showOptions)}
      onCopied={copied}
    />
  );
}

function MintedCode({ organizationSlug, code, stale, founding, cloudInit, onCloudInit, options, onOptions, onCopied }: {
  organizationSlug: string;
  code: InstallCode;
  /** A new code is on its way, and this one stops working when it lands. */
  stale: boolean;
  founding: boolean;
  cloudInit: boolean;
  onCloudInit: (cloudInit: boolean) => void;
  /** Shown when Options is open. */
  options: ReactNode;
  onOptions: () => void;
  onCopied: () => void;
}) {
  const keep = useKeepInstallCode(organizationSlug);
  const progress = useQuery(installCodeProgressQueryOptions(organizationSlug, code.id)).data;
  const lines = installCodeLines(code);
  const kept = () => {
    keep.mutate(code.id);
    onCopied();
  };
  return (
    <div className="flex flex-col gap-3">
      <CommandLine value={cloudInit ? lines.cloudInit : lines.shell} multiline={cloudInit} stale={stale} onCopied={kept} />
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <p className="text-sm text-muted-foreground">{reach(code, progress)}</p>
        <div className="flex items-center">
          <Button variant="ghost" size="sm" onClick={() => onCloudInit(!cloudInit)}>{cloudInit ? "Use shell" : "Use cloud-init"}</Button>
          <Button variant="ghost" size="sm" aria-expanded={options !== null} onClick={onOptions}>Options</Button>
        </div>
      </div>
      {options}
      <Separator />
      <Timeline organizationSlug={organizationSlug} progress={progress} founding={founding} />
      {founding && code.ingressClosed ? <p className="text-sm text-muted-foreground">Keep this tab open until your server joins.</p> : null}
    </div>
  );
}

/** What the code still adds, and until when. */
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

/** The newest Server that hasn't joined yet, or the newest one, step by step. */
function Timeline({ organizationSlug, progress, founding }: { organizationSlug: string; progress: InstallCodeProgress | undefined; founding: boolean }) {
  const all = progress?.servers ?? [];
  const server = [...all].reverse().find((candidate) => !candidate.joined) ?? all.at(-1);
  const at = installStep(server);
  const current = at === null ? 0 : STEPS.findIndex(({ step }) => step === at);
  const waits = useApproval(organizationSlug, !founding && at === "cluster" ? server?.name ?? null : null);
  const joined = all.filter((candidate) => candidate.joined).length;
  return (
    <div className="flex flex-col gap-2">
      {all.length > 1 ? <p className="text-sm text-muted-foreground">{joined} of {all.length} joined</p> : null}
      <ol className="flex flex-col">
        {STEPS.map(({ step, label, waiting }, index) => {
          const done = index < current || at === "online";
          const active = index === current && !done;
          const shown = step === "cluster" && !founding ? (waits ? "Waiting for your approval" : "Joining your cluster") : active && waiting !== undefined ? waiting : label;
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
      {waits ? <p className="text-sm text-muted-foreground">Approve it under Waiting for approval on the Servers page.</p> : null}
    </div>
  );
}

/** Whether the Server named `name` waits for a person to approve its join. */
function useApproval(organizationSlug: string, name: string | null) {
  const joins = useQuery({ ...pendingJoinsQueryOptions(organizationSlug, null), enabled: name !== null }).data ?? [];
  return name !== null && joins.some((pending) => pending.join.machine.name === name);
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
