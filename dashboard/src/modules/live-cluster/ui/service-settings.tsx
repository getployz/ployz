/**
 * A Service's settings past its image and command: healthcheck, limits, restarts and stops, how a Deploy replaces it,
 * and where it runs. Each stages one Patch edit on the spec its copies run, as `ployz set` would, which the next Deploy
 * signs. The values are the spec's own, lowered as `ployz.ts` lowers them, so the Servers see one shape either way.
 */
import type {
  ContainerResources, HealthcheckSpec, PatchChange, PatchEdit, PatchReplicas, Placement, PreDeployHook, RestartPolicy, ServiceSettingInput,
  UpdateConfig, UpdateOrder,
} from "@ployz/sdk";
import { parseServiceSetting } from "@ployz/sdk/config";
import { Schema } from "effect";
import { useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";
import { toErrorMessage } from "#/lib/error-message";
import { type CanvasService, stagedValue } from "../environment-model";

type FieldProps = { service: CanvasService; disabled: boolean; onStage: (edit: PatchEdit) => void };

/** The value each edit these fields stage carries, by its key. */
type Values = {
  healthcheck: HealthcheckSpec | null;
  resources: ContainerResources;
  restart: RestartPolicy;
  stop_signal: string | null;
  stop_timeout: number | null;
  update: UpdateConfig;
  pre_deploy: PreDeployHook | null;
  placement: Placement;
  replicas: PatchReplicas;
};

/** Each edit from the change of the one value it carries. */
type Edits = { readonly [K in keyof Values]: (change: PatchChange<Values[K]>) => PatchEdit };

const EDITS: Edits = {
  healthcheck: (healthcheck) => ({ healthcheck }),
  resources: (resources) => ({ resources }),
  restart: (restart) => ({ restart }),
  stop_signal: (stop_signal) => ({ stop_signal }),
  stop_timeout: (stop_timeout) => ({ stop_timeout }),
  update: (update) => ({ update }),
  pre_deploy: (pre_deploy) => ({ pre_deploy }),
  placement: (placement) => ({ placement }),
  replicas: (replicas) => ({ replicas }),
};

/** A field as the Service runs it, with what is staged on it, and the edit that stages `to` in its place. */
function setting<K extends keyof Values>(service: CanvasService, key: K, running: Values[K]) {
  // SAFETY: the edit staged under `key` carries a change of that key's value.
  const staged = stagedValue(service.edits, key) as PatchChange<Values[K]> | undefined;
  const from = staged === undefined ? running : staged.from;
  return {
    now: staged === undefined ? running : staged.to,
    staged: staged !== undefined,
    edit: (to: Values[K]) => EDITS[key]({ from, to }),
  };
}

/** The message `ployz.ts` refuses `setting` with, or null when it takes it. */
function refusal(setting: ServiceSettingInput): string | null {
  try {
    parseServiceSetting(setting.field, setting.value);
    return null;
  } catch (error) {
    return toErrorMessage(error, "That value isn't allowed.");
  }
}

const seconds = (millis: number | null | undefined) => millis === null || millis === undefined ? "" : String(Math.round(millis / 1000));

function Heading({ children, staged }: { children: string; staged: boolean }) {
  return <h3 className="flex items-center gap-2 text-sm font-semibold">{children}{staged ? <Badge variant="changed">Staged</Badge> : null}</h3>;
}

function Problem({ text }: { text: string | null }) {
  return text === null ? null : <p role="alert" className="text-sm text-destructive">{text}</p>;
}

/** A choice from a fixed list, its trigger pink while staged. */
function Choice<T extends string>({ label, value, items, staged, disabled, onChange }: {
  label: string;
  value: T;
  items: ReadonlyArray<{ readonly value: T; readonly label: string }>;
  staged: boolean;
  disabled: boolean;
  onChange: (next: T) => void;
}) {
  return (
    <Select items={items} value={value} disabled={disabled} onValueChange={(next) => { if (next !== null && next !== value) onChange(next); }}>
      <SelectTrigger aria-label={label} data-changed={staged ? true : undefined} className="w-full"><SelectValue /></SelectTrigger>
      <SelectContent>
        {items.map((item) => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}
      </SelectContent>
    </Select>
  );
}

/** A number typed in a box, staged on Enter or when focus leaves it; an empty box stages `empty`. */
function NumberBox({ id, label, value, suffix, staged, disabled, onCommit }: {
  id: string;
  label: string;
  value: string;
  suffix: string;
  staged: boolean;
  disabled: boolean;
  onCommit: (text: string) => void;
}) {
  const [text, setText] = useState(value);
  const commit = () => { if (text.trim() !== value) onCommit(text.trim()); };
  return (
    <div className="flex flex-col gap-1">
      <Label htmlFor={id} className="font-normal">{label}</Label>
      <div className="flex items-center gap-2">
        <Input id={id} inputMode="decimal" className="w-28" value={text} disabled={disabled} data-changed={staged ? true : undefined}
          onChange={(event) => setText(event.target.value)} onBlur={commit} onKeyDown={(event) => { if (event.key === "Enter") commit(); }} />
        <span className="text-sm text-muted-foreground">{suffix}</span>
      </div>
    </div>
  );
}

type CheckKind = "image" | "off" | "http" | "command";
type CheckDraft = { kind: CheckKind; path: string; port: string; command: string; timeout: string };

/** The seconds a new copy may take to pass, as `ployz.ts` lowers a healthcheck with none set. */
const CHECK_TIMEOUT = 300;

const isText = Schema.is(Schema.String);

/** The port an HTTP check probes when none is set: the domains' port, else PORT, else 8080, as lowering picks it. */
function defaultPort(service: CanvasService): string {
  const routed = service.spec.ports.flatMap((port) => port.mode === "ingress" || port.mode === "ingress_login" ? [port.container_port] : []);
  if (routed.length > 0 && routed.every((port) => port === routed[0])) return String(routed[0]);
  const declared = service.spec.container.environment["PORT"];
  return isText(declared) && /^\d+$/u.test(declared) ? declared : "8080";
}

function draftOf(check: HealthcheckSpec | null, port: string): CheckDraft {
  const blank = { path: "/", port, command: "", timeout: String(CHECK_TIMEOUT) };
  if (check === null) return { kind: "image", ...blank };
  switch (check.state) {
    case "disabled": return { kind: "off", ...blank };
    case "http": return { ...blank, kind: "http", path: check.path, port: String(check.port), timeout: String(check.timeout_seconds) };
    case "configured": {
      const [form, ...rest] = check.test;
      // A CMD check's arguments show joined, and stage as one shell line only if edited.
      return { ...blank, kind: "command", command: form === "CMD-SHELL" ? rest[0] ?? "" : rest.join(" "), timeout: seconds(check.deadline_millis ?? check.start_period_millis) || String(CHECK_TIMEOUT) };
    }
  }
}

/** The healthcheck `draft` asks for, or why `ployz.ts` would refuse it. Keeps a command check's own timings. */
function checkOf(draft: CheckDraft, was: HealthcheckSpec | null): { ok: true; check: HealthcheckSpec | null } | { ok: false; why: string } {
  if (draft.kind === "image") return { ok: true, check: null };
  if (draft.kind === "off") return { ok: true, check: { state: "disabled" } };
  const timeoutSeconds = Number(draft.timeout === "" ? CHECK_TIMEOUT : draft.timeout);
  if (draft.kind === "http") {
    const port = Number(draft.port);
    const why = refusal({ field: "healthcheck", value: { type: "http", path: draft.path.trim(), port, timeoutSeconds } });
    if (why !== null) return { ok: false, why };
    return { ok: true, check: { state: "http", path: draft.path.trim(), port, timeout_seconds: timeoutSeconds } };
  }
  const line = draft.command.trim();
  const why = refusal({ field: "healthcheck", value: { type: "command", command: line, timeoutSeconds } });
  if (why !== null) return { ok: false, why };
  const timings = was?.state === "configured" ? was : {
    interval_millis: 10_000, timeout_millis: 5_000, start_interval_millis: 1_000, retries: 3,
  };
  return { ok: true, check: {
    state: "configured", ...timings, test: ["CMD-SHELL", line], start_period_millis: timeoutSeconds * 1000, deadline_millis: timeoutSeconds * 1000,
  } };
}

const CHECK_KINDS = [
  { value: "image", label: "The image's own" },
  { value: "http", label: "HTTP path" },
  { value: "command", label: "Command" },
  { value: "off", label: "Off" },
] as const satisfies ReadonlyArray<{ value: CheckKind; label: string }>;

/** The check a new copy passes before it takes traffic. */
export function HealthcheckField(props: FieldProps) {
  const field = setting(props.service, "healthcheck", props.service.spec.container.healthcheck);
  // A staged or discarded check starts the form again from it.
  return <HealthcheckForm key={JSON.stringify(field.now)} {...props} field={field} />;
}

function HealthcheckForm({ service, disabled, onStage, field }: FieldProps & { field: ReturnType<typeof setting<"healthcheck">> }) {
  const shown = draftOf(field.now, defaultPort(service));
  const [draft, setDraft] = useState(shown);
  const [problem, setProblem] = useState<string | null>(null);
  const dirty = JSON.stringify(draft) !== JSON.stringify(shown);
  const set = (change: Partial<CheckDraft>) => { setProblem(null); setDraft({ ...draft, ...change }); };
  const stage = () => {
    const next = checkOf(draft, field.now);
    if (!next.ok) return setProblem(next.why);
    onStage(field.edit(next.check));
  };
  return (
    <section className="flex flex-col gap-2">
      <Heading staged={field.staged}>Healthcheck</Heading>
      <Choice label="Healthcheck" value={draft.kind} items={CHECK_KINDS} staged={field.staged} disabled={disabled} onChange={(kind) => set({ kind })} />
      {draft.kind === "http" ? (
        <div className="flex gap-2">
          <Input aria-label="Healthcheck path" className="min-w-0 flex-1 font-mono" value={draft.path} disabled={disabled} data-changed={field.staged ? true : undefined}
            onChange={(event) => set({ path: event.target.value })} />
          <Input aria-label="Healthcheck port" inputMode="numeric" className="w-20 font-mono" value={draft.port} disabled={disabled} data-changed={field.staged ? true : undefined}
            onChange={(event) => set({ port: event.target.value })} />
        </div>
      ) : null}
      {draft.kind === "command" ? (
        <Input aria-label="Healthcheck command" className="font-mono" placeholder="curl -fsS localhost:8080/health" value={draft.command}
          disabled={disabled} data-changed={field.staged ? true : undefined} onChange={(event) => set({ command: event.target.value })} />
      ) : null}
      {draft.kind === "http" || draft.kind === "command" ? (
        <div className="flex items-center gap-2">
          <Label htmlFor="live-check-timeout" className="font-normal">Timeout</Label>
          <Input id="live-check-timeout" inputMode="numeric" className="w-20" value={draft.timeout} disabled={disabled} data-changed={field.staged ? true : undefined}
            onChange={(event) => set({ timeout: event.target.value })} />
          <span className="text-sm text-muted-foreground">seconds</span>
        </div>
      ) : null}
      {dirty ? <div><Button variant="outline" size="sm" disabled={disabled} onClick={stage}>Stage healthcheck</Button></div> : null}
      <Problem text={problem} />
    </section>
  );
}

const NANOS_PER_CPU = 1e9;
const BYTES_PER_GB = 1e9;

/** The most CPU and memory each copy may use. */
export function LimitsField({ service, disabled, onStage }: FieldProps) {
  const field = setting(service, "resources", service.spec.container.resources);
  const [problem, setProblem] = useState<string | null>(null);
  const { cpu_nanos: cpu, memory_bytes: memory } = field.now;
  const commit = (key: "cpuLimit" | "memLimit", text: string) => {
    const value = text === "" ? null : Number(text);
    const why = value === null ? null : refusal(key === "cpuLimit" ? { field: key, value } : { field: key, value });
    setProblem(why);
    if (why !== null || value === null && (key === "cpuLimit" ? cpu : memory) === null) return;
    onStage(field.edit(key === "cpuLimit"
      ? { ...field.now, cpu_nanos: value === null ? null : Math.round(value * NANOS_PER_CPU) }
      : { ...field.now, memory_bytes: value === null ? null : Math.round(value * BYTES_PER_GB) }));
  };
  return (
    <section className="flex flex-col gap-2" key={JSON.stringify(field.now)}>
      <Heading staged={field.staged}>Limits</Heading>
      <div className="flex flex-wrap gap-4">
        <NumberBox id="live-cpu" label="CPU" suffix="vCPUs" value={cpu === null ? "" : String(cpu / NANOS_PER_CPU)} staged={field.staged}
          disabled={disabled} onCommit={(text) => commit("cpuLimit", text)} />
        <NumberBox id="live-memory" label="Memory" suffix="GB" value={memory === null ? "" : String(memory / BYTES_PER_GB)} staged={field.staged}
          disabled={disabled} onCommit={(text) => commit("memLimit", text)} />
      </div>
      <p className="text-xs text-muted-foreground">Empty means no limit.</p>
      <Problem text={problem} />
    </section>
  );
}

type RestartName = RestartPolicy["name"];

const RESTARTS = [
  { value: "unless-stopped", label: "Unless stopped" },
  { value: "on-failure", label: "On failure" },
  { value: "always", label: "Always" },
  { value: "no", label: "Never" },
] as const satisfies ReadonlyArray<{ value: RestartName; label: string }>;

/** The retries `ployz.ts` gives an on-failure policy with none set. */
const MAX_RETRIES = 10;

const SIGNALS = ["SIGTERM", "SIGINT", "SIGQUIT", "SIGHUP", "SIGUSR1", "SIGUSR2", "SIGWINCH"] as const;
const AUTO = "auto";
const SIGNAL_ITEMS = [{ value: AUTO, label: "Automatic" }, ...SIGNALS.map((signal) => ({ value: signal, label: signal }))];

/** When a stopped copy starts again, and how a copy is asked to stop. */
export function StopsField({ service, disabled, onStage }: FieldProps) {
  const { container } = service.spec;
  const restart = setting(service, "restart", container.restart);
  const signal = setting(service, "stop_signal", container.stop_signal ?? null);
  const grace = setting(service, "stop_timeout", container.stop_timeout_secs);
  const [problem, setProblem] = useState<string | null>(null);
  const policy = restart.now;
  const retries = policy.name === "on-failure" ? policy.maximum_retry_count : null;
  const pick = (name: RestartName) => onStage(restart.edit(name === "on-failure" ? { name, maximum_retry_count: MAX_RETRIES } : { name }));
  const commitRetries = (text: string) => {
    const value = Number(text === "" ? MAX_RETRIES : text);
    const why = refusal({ field: "maxRetries", value });
    setProblem(why);
    if (why === null) onStage(restart.edit({ name: "on-failure", maximum_retry_count: value }));
  };
  const commitGrace = (text: string) => {
    const value = text === "" ? null : Number(text);
    const why = value === null ? null : refusal({ field: "stopGracePeriod", value });
    setProblem(why);
    if (why === null) onStage(grace.edit(value));
  };
  return (
    <section className="flex flex-col gap-3" key={JSON.stringify([policy, signal.now, grace.now])}>
      <Heading staged={restart.staged || signal.staged || grace.staged}>Restarts and stops</Heading>
      <div className="flex flex-col gap-1">
        <Label className="font-normal">Restart policy</Label>
        <Choice label="Restart policy" value={policy.name} items={RESTARTS} staged={restart.staged} disabled={disabled} onChange={pick} />
      </div>
      {policy.name === "on-failure" ? (
        <NumberBox id="live-retries" label="Max retries" suffix="times" value={String(retries ?? MAX_RETRIES)}
          staged={restart.staged} disabled={disabled} onCommit={commitRetries} />
      ) : null}
      <div className="flex flex-col gap-1">
        <Label className="font-normal">Stop signal</Label>
        <Choice label="Stop signal" value={signal.now ?? AUTO} items={SIGNAL_ITEMS} staged={signal.staged} disabled={disabled}
          onChange={(next) => onStage(signal.edit(next === AUTO ? null : next))} />
      </div>
      <NumberBox id="live-grace" label="Stop grace period" suffix="seconds" value={grace.now === null ? "" : String(grace.now)}
        staged={grace.staged} disabled={disabled} onCommit={commitGrace} />
      <Problem text={problem} />
    </section>
  );
}

const ORDERS = [
  { value: AUTO, label: "Automatic" },
  { value: "start_first", label: "Start first" },
  { value: "stop_first", label: "Stop first" },
  { value: "rolling", label: "Rolling, one server at a time" },
] as const satisfies ReadonlyArray<{ value: UpdateOrder | typeof AUTO; label: string }>;


/** A pre-deploy command as a person types it: what `/bin/sh -c` runs, else its arguments. */
function hookLine(hook: PreDeployHook | null) {
  if (hook === null) return "";
  const { command } = hook;
  return command.length === 3 && command[0] === "/bin/sh" && command[1] === "-c" ? command[2] ?? "" : command.join(" ");
}

/** The seconds a pre-deploy command may run with none set, as `ployz.ts` lowers it. */
const HOOK_TIMEOUT = 300;

/** How a Deploy replaces the Service's copies, and the command it runs once before it starts them. */
export function DeployField({ service, disabled, onStage }: FieldProps) {
  const { spec } = service;
  const update = setting(service, "update", spec.update);
  const hook = setting(service, "pre_deploy", spec.pre_deploy);
  return (
    <section className="flex flex-col gap-3">
      <Heading staged={update.staged || hook.staged}>Deploys</Heading>
      <div className="flex flex-col gap-1">
        <Label className="font-normal">Update order</Label>
        <Choice label="Update order" value={update.now.order ?? AUTO} items={ORDERS} staged={update.staged} disabled={disabled}
          onChange={(order) => onStage(update.edit({ ...update.now, order: order === AUTO ? null : order }))} />
      </div>
      <PreDeploy key={JSON.stringify(hook.now)} hook={hook} disabled={disabled} onStage={onStage} />
    </section>
  );
}

function PreDeploy({ hook, disabled, onStage }: { hook: ReturnType<typeof setting<"pre_deploy">>; disabled: boolean; onStage: (edit: PatchEdit) => void }) {
  const shown = { line: hookLine(hook.now), timeout: seconds(hook.now?.timeout_millis) || String(HOOK_TIMEOUT) };
  const [draft, setDraft] = useState(shown);
  const [problem, setProblem] = useState<string | null>(null);
  const dirty = draft.line !== shown.line || draft.timeout !== shown.timeout;
  const stage = () => {
    const line = draft.line.trim();
    if (line === "") return onStage(hook.edit(null));
    const timeout = Number(draft.timeout === "" ? HOOK_TIMEOUT : draft.timeout);
    const why = refusal({ field: "preDeployCommand", value: line }) ?? refusal({ field: "preDeployTimeout", value: timeout });
    if (why !== null) return setProblem(why);
    onStage(hook.edit({
      environment: {}, privileged: null, user: null, ...hook.now,
      command: ["/bin/sh", "-c", line], timeout_millis: timeout * 1000,
    }));
  };
  return (
    <div className="flex flex-col gap-2">
      <Label htmlFor="live-pre-deploy" className="font-normal">Pre-deploy command</Label>
      <Textarea id="live-pre-deploy" className="font-mono" rows={2} value={draft.line} disabled={disabled} placeholder="None"
        data-changed={hook.staged ? true : undefined} onChange={(event) => { setProblem(null); setDraft({ ...draft, line: event.target.value }); }} />
      {draft.line.trim() !== "" ? (
        <div className="flex items-center gap-2">
          <Label htmlFor="live-pre-deploy-timeout" className="font-normal">Timeout</Label>
          <Input id="live-pre-deploy-timeout" inputMode="numeric" className="w-20" value={draft.timeout} disabled={disabled} data-changed={hook.staged ? true : undefined}
            onChange={(event) => { setProblem(null); setDraft({ ...draft, timeout: event.target.value }); }} />
          <span className="text-sm text-muted-foreground">seconds</span>
        </div>
      ) : null}
      <p className="text-xs text-muted-foreground">Runs once in /bin/sh before new copies start.</p>
      {dirty ? <div><Button variant="outline" size="sm" disabled={disabled} onClick={stage}>Stage pre-deploy command</Button></div> : null}
      <Problem text={problem} />
    </div>
  );
}

const REGION_LABEL = "node.labels.region==";
const ANY = "";

/** The one region `constraints` keep a Service in, as `Region::required_by` reads it, or ANY. */
const keptIn = (constraints: ReadonlyArray<string>) =>
  constraints.find((constraint) => constraint.startsWith(REGION_LABEL))?.slice(REGION_LABEL.length) ?? ANY;

/**
 * Where the Service's copies run: one region, kept by a placement constraint as `Region::keep` writes it, or the
 * counts by region a version already holds.
 */
export function RegionField({ service, regions, disabled, onStage }: FieldProps & { regions: ReadonlyArray<string> }) {
  const placement = setting(service, "placement", service.spec.placement);
  const replicas = setting(service, "replicas", { mode: service.spec.mode, regions: service.spec.regions, rows: service.spec.rows });
  const counts = Object.entries(replicas.now.regions ?? {});
  if ((replicas.now.rows ?? []).length > 0) {
    return (
      <section className="flex flex-col gap-2">
        <Heading staged={false}>Region</Heading>
        <p className="text-sm text-muted-foreground">Its copies run by rows of servers, which can't be changed in this release.</p>
      </section>
    );
  }
  if (counts.length > 0) return <RegionCounts key={JSON.stringify(counts)} replicas={replicas} counts={counts} disabled={disabled} onStage={onStage} />;
  const kept = keptIn(placement.now.constraints);
  const items = [{ value: ANY, label: "Any region" }, ...[...new Set([...regions, ...(kept === ANY ? [] : [kept])])].sort().map((region) => ({ value: region, label: region }))];
  const pick = (region: string) => onStage(placement.edit({
    constraints: [...placement.now.constraints.filter((constraint) => !constraint.startsWith(REGION_LABEL)), ...(region === ANY ? [] : [`${REGION_LABEL}${region}`])],
  }));
  return (
    <section className="flex flex-col gap-2">
      <Heading staged={placement.staged}>Region</Heading>
      <Choice label="Region" value={kept} items={items} staged={placement.staged} disabled={disabled} onChange={pick} />
    </section>
  );
}

function RegionCounts({ replicas, counts, disabled, onStage }: {
  replicas: ReturnType<typeof setting<"replicas">>;
  counts: ReadonlyArray<[string, number]>;
  disabled: boolean;
  onStage: (edit: PatchEdit) => void;
}) {
  const [problem, setProblem] = useState<string | null>(null);
  const commit = (region: string, text: string) => {
    const count = Number(text);
    if (!Number.isInteger(count) || count < 1) return setProblem("A region runs at least one copy.");
    const regions = { ...replicas.now.regions, [region]: count };
    const total = Object.values(regions).reduce((sum, each) => sum + each, 0);
    const why = refusal({ field: "replicas", value: total });
    setProblem(why);
    if (why === null) onStage(replicas.edit({ ...replicas.now, mode: { mode: "replicated", replicas: total }, regions }));
  };
  return (
    <section className="flex flex-col gap-2">
      <Heading staged={replicas.staged}>Copies by region</Heading>
      <div className="flex flex-wrap gap-4">
        {counts.map(([region, count]) => (
          <NumberBox key={region} id={`live-region-${region}`} label={region} suffix="copies" value={String(count)} staged={replicas.staged}
            disabled={disabled} onCommit={(text) => commit(region, text)} />
        ))}
      </div>
      <Problem text={problem} />
    </section>
  );
}
