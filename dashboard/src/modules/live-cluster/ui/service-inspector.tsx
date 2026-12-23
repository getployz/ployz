import type { EnvValue, PatchEdit, PortPublication, RequestedServiceSpec, SealedIdentity, Signed } from "@ployz/sdk";
import { environmentId, sealedDigest } from "@ployz/sdk/config";
import { useQuery } from "@tanstack/react-query";
import { Option, Schema } from "effect";
import { useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { Textarea } from "#/components/ui/textarea";
import { toErrorMessage } from "#/lib/error-message";
import { cn } from "#/lib/utils";
import type { StagedSource } from "#/modules/drafts/staged-source";
import { CanvasInspectorHeader } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import { portsAction } from "../domain-login";
import { type CanvasService, stagedValue, stagedVars } from "../environment-model";
import { useFleet, useLiveCluster, useStaging } from "../live-cluster-provider";
import { serviceVersionsQuery } from "../live-cluster.queries";
import type { StageAction } from "#/modules/drafts/drafts.server";
import { ConfigFilesSection } from "./config-files-section";
import { DomainsSection } from "./domains-section";
import { copiesState } from "./environment-canvas";
import { DeployField, HealthcheckField, LimitsField, RegionField, StopsField } from "./service-settings";

type Params = { organizationSlug: string; projectSlug: string; environmentSlug: string };

const isText = Schema.is(Schema.String);

/** A variable's value as a person reads it: text as it is, a secret only as that. */
export function shownValue(value: EnvValue | null | undefined): string {
  if (value === null || value === undefined) return "unset";
  if (isText(value)) return value;
  if ("sealed" in value) return "secret";
  return value.template.map((part) => isText(part) ? part : "(secret)").join("");
}

const isSecret = (value: EnvValue | null | undefined) => value !== null && value !== undefined && !isText(value);

/** One Service in the inspector: what its copies run, read from the Servers, and what is staged on it. */
export function ServiceInspector({ params, namespace, service, takenHosts }: {
  params: Params;
  namespace: string;
  service: CanvasService;
  /** Hostnames other Services here answer. */
  takenHosts: ReadonlySet<string>;
}) {
  const { patch, stage } = useStaging(namespace);
  const { sealed } = useLiveCluster();
  const fleet = useFleet();
  const regions = [...new Set((fleet?.servers ?? []).flatMap((server) => server.region ?? []))];
  const state = copiesState(service);

  /** Stage `edit` on a running Service, or fold it into a new one's draft. */
  const edit = (change: PatchEdit, also: PatchEdit[] = []) => {
    const { id } = service;
    if (id !== null) {
      return stage.mutate([...also, change].map((one): StageAction => ({ stage: { service_id: id, name: service.name, edit: one } })));
    }
    const draft = (patch.new ?? []).find((spec) => spec.name === service.name);
    if (draft === undefined) return;
    stage.mutate([{ put_new: { spec: landNew(draft, [...also, change]) } }]);
  };

  /** Change the Service's ports against the staging that stands when the change is sent. */
  const editPorts = (change: (ports: ReadonlyArray<PortPublication>) => PortPublication[], onRefused?: () => void) =>
    stage.mutate({ fromLatest: (latest) => [portsAction(latest, service, change)] }, { onError: onRefused });

  return (
    <div className="flex h-full flex-col">
      <CanvasInspectorHeader params={params}>
        <div className="flex items-center gap-2">
          <h2 className="truncate text-base font-semibold">{service.name}</h2>
          {service.removing ? <Badge variant="changed">Removing</Badge> : service.isNew ? <Badge variant="changed">New</Badge>
            : service.edits.length > 0 ? <Badge variant="changed">Staged</Badge> : null}
        </div>
      </CanvasInspectorHeader>
      <div className="flex flex-col gap-6 overflow-y-auto p-4">
        {stage.isError ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(stage.error, "That change wasn't staged.")}</p> : null}
        {service.mixed ? <p className="text-sm text-warning">Its copies run different specs. Deploy one version to all of them before editing it here.</p> : null}
        {service.source !== null ? <SourceSection source={service.source} /> : <ImageField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />}
        <CommandField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <ReplicasField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <Variables namespace={namespace} cluster={fleet?.cluster ?? null} sealed={sealed} service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <DomainsSection service={service} place={params} taken={takenHosts} disabled={service.mixed || stage.isPending} onPorts={editPorts} />
        <ConfigFilesSection service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <HealthcheckField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <LimitsField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <StopsField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <DeployField service={service} disabled={service.mixed || stage.isPending} onStage={edit} />
        <RegionField service={service} regions={regions} disabled={service.mixed || stage.isPending} onStage={edit} />
        {service.isNew ? null : (
          <section className="flex flex-col gap-2">
            <h3 className="text-sm font-semibold">Copies</h3>
            <p className="text-sm">{state.words}</p>
            <ul className="flex flex-col gap-1 text-sm">
              {service.copies.map((copy, index) => (
                <li key={index} className="flex justify-between gap-2">
                  <span>{copy.machine}</span>
                  <span className="text-muted-foreground">{copy.state}{copy.health !== null && copy.health !== "not_configured" ? `, ${copy.health}` : ""}</span>
                </li>
              ))}
            </ul>
          </section>
        )}
        {service.id === null ? null : <Versions serviceId={service.id} />}
        <section className="flex flex-col gap-2">
          <h3 className="text-sm font-semibold">Staged changes</h3>
          {service.edits.length === 0 && !service.removing && !service.isNew
            ? <p className="text-sm text-muted-foreground">Nothing staged on {service.name}.</p>
            : (
              <div className="flex gap-2">
                <Button variant="outline" size="sm" disabled={stage.isPending} onClick={() => stage.mutate(service.id === null
                  ? [{ drop_new: { name: service.name } }]
                  : [{ unstage: { service_id: service.id } }])}>
                  Discard changes to {service.name}
                </Button>
              </div>
            )}
          {service.id !== null && !service.removing ? (
            <div>
              <Button variant="destructive" size="sm" disabled={stage.isPending}
                onClick={() => service.id !== null && stage.mutate([{ remove: { service_id: service.id, name: service.name } }])}>
                Remove {service.name}
              </Button>
            </div>
          ) : null}
        </section>
      </div>
    </div>
  );
}

/** A new Service's draft with `edits` landed on it, the way a running Service's staged edits land. */
function landNew(draft: RequestedServiceSpec, edits: PatchEdit[]): RequestedServiceSpec {
  let container = { ...draft.container };
  let { mode, ports, configs, placement, regions, rows, pre_deploy, update } = draft;
  for (const change of edits) {
    if ("image" in change) container = { ...container, image: change.image.to };
    if ("command" in change) container = { ...container, command: change.command.to };
    if ("sealed_identity" in change) container = { ...container, sealed_identity: change.sealed_identity.to ?? undefined };
    if ("replicas" in change) ({ mode, regions, rows } = change.replicas.to);
    if ("healthcheck" in change) container = { ...container, healthcheck: change.healthcheck.to };
    if ("resources" in change) container = { ...container, resources: change.resources.to };
    if ("restart" in change) container = { ...container, restart: change.restart.to };
    if ("stop_timeout" in change) container = { ...container, stop_timeout_secs: change.stop_timeout.to };
    if ("stop_signal" in change) container = { ...container, stop_signal: change.stop_signal.to ?? undefined };
    if ("placement" in change) placement = change.placement.to;
    if ("pre_deploy" in change) pre_deploy = change.pre_deploy.to;
    if ("update" in change) update = change.update.to;
    if ("var" in change) {
      const environment = { ...container.environment };
      if (change.var.to === null) delete environment[change.var.key];
      else environment[change.var.key] = change.var.to;
      container = { ...container, environment };
    }
    if ("ports" in change) ports = change.ports.to;
    if ("config_mounts" in change) container = { ...container, config_mounts: change.config_mounts.to };
    if ("config" in change) {
      const { name, to } = change.config;
      const others = configs.filter((config) => config.name !== name);
      configs = to === null ? others : [...others, { name, content: to }];
    }
  }
  return { ...draft, mode, ports, configs, placement, regions, rows, pre_deploy, update, container };
}

type FieldProps = { service: CanvasService; disabled: boolean; onStage: (edit: PatchEdit, also?: PatchEdit[]) => void };

/** What a new Service builds from. Nothing here has built yet. */
function SourceSection({ source }: { source: StagedSource }) {
  const rows = [
    ["Repository", source.repository],
    ["Branch", source.branch],
    ["Folder", source.rootDir],
  ] as const;
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold">Source</h3>
      <dl className="flex flex-col gap-1 text-sm">
        {rows.map(([name, value]) => (
          <div key={name} className="flex justify-between gap-4">
            <dt className="text-muted-foreground">{name}</dt>
            <dd className="min-w-0 break-all font-mono text-xs">{value}</dd>
          </div>
        ))}
        <div className="flex justify-between gap-4">
          <dt className="text-muted-foreground">Build</dt>
          <dd>{source.build.buildMethod === "dockerfile" ? "Dockerfile" : "Detected"}</dd>
        </div>
      </dl>
    </section>
  );
}

function ImageField({ service, disabled, onStage }: FieldProps) {
  const running = service.spec.container.image;
  const staged = stagedValue(service.edits, "image");
  const [text, setText] = useState(staged?.to ?? running);
  const commit = () => {
    const to = text.trim();
    if (to === "" || to === (staged?.to ?? running)) return;
    onStage({ image: { from: staged?.from ?? running, to } });
  };
  return (
    <section className="flex flex-col gap-2">
      <Label htmlFor="live-image" className="flex items-center gap-2">Image {staged !== undefined ? <Badge variant="changed">Staged</Badge> : null}</Label>
      <Input id="live-image" className="font-mono" value={text} disabled={disabled} onChange={(event) => setText(event.target.value)}
        onBlur={commit} onKeyDown={(event) => { if (event.key === "Enter") commit(); }} />
      {staged !== undefined ? <p className="text-xs text-muted-foreground">Runs <span className="font-mono">{staged.from}</span> now.</p> : null}
    </section>
  );
}

function CommandField({ service, disabled, onStage }: FieldProps) {
  const running = service.spec.container.command ?? [];
  const staged = stagedValue(service.edits, "command");
  const [text, setText] = useState((staged?.to ?? running).join("\n"));
  const commit = () => {
    const to = text.split("\n").filter((word) => word !== "");
    if (JSON.stringify(to) === JSON.stringify(staged?.to ?? running)) return;
    onStage({ command: { from: staged?.from ?? running, to } });
  };
  return (
    <section className="flex flex-col gap-2">
      <Label htmlFor="live-command" className="flex items-center gap-2">Start command {staged !== undefined ? <Badge variant="changed">Staged</Badge> : null}</Label>
      <Textarea id="live-command" className="font-mono" rows={2} value={text} disabled={disabled} placeholder="The image's own"
        onChange={(event) => setText(event.target.value)} onBlur={commit} />
      <p className="text-xs text-muted-foreground">One argument per line.</p>
    </section>
  );
}

function ReplicasField({ service, disabled, onStage }: FieldProps) {
  const { spec } = service;
  const staged = stagedValue(service.edits, "replicas");
  const mode = staged?.to.mode ?? spec.mode;
  const [text, setText] = useState(mode.mode === "replicated" ? String(mode.replicas) : "");
  const placed = (spec.rows ?? []).length > 0 || Object.keys(spec.regions ?? {}).length > 0;
  if (mode.mode !== "replicated" || placed) return null;
  const commit = () => {
    const to = Number(text);
    if (!Number.isInteger(to) || to < 0 || to === mode.replicas) return;
    onStage({ replicas: { from: staged?.from ?? { mode: spec.mode }, to: { mode: { mode: "replicated", replicas: to } } } });
  };
  return (
    <section className="flex flex-col gap-2">
      <Label htmlFor="live-replicas" className="flex items-center gap-2">Replicas {staged !== undefined ? <Badge variant="changed">Staged</Badge> : null}</Label>
      <Input id="live-replicas" type="number" min={0} className="w-24" value={text} disabled={disabled}
        onChange={(event) => setText(event.target.value)} onBlur={commit} onKeyDown={(event) => { if (event.key === "Enter") commit(); }} />
    </section>
  );
}

/** A JSON secret on one line: JSON strings hold no raw line break, and logs can't hide a line as short as `{`. */
function jsonOnOneLine(value: string): string {
  if (!/^\s*[{[]/.test(value)) return value;
  try {
    JSON.parse(value);
    return value.replace(/[\r\n]+/g, "");
  } catch {
    return value;
  }
}

/** Why a variable named `key` can only be readable, or null when it can be sealed. */
function whyReadable(key: string, cluster: string | null): string | null {
  if (cluster === null) return "Your servers hold no key to seal a secret to, so this variable will be readable.";
  return key === "PORT" ? "PORT can't be sealed: Ployz reads it to route traffic." : null;
}

/** A Service's variables. A new one is sealed unless the person unticks Secret; a readable one stays so until they say. */
export function Variables({ namespace, cluster, sealed, service, disabled, onStage }: FieldProps & {
  namespace: string;
  /** The Sealing Key to seal to. */
  cluster: string | null;
  /** Takes the digest of each value sealed here. */
  sealed: Set<string>;
}) {
  const running = service.spec.container.environment ?? {};
  const staged = stagedVars(service.edits);
  const keys = [...new Set([...Object.keys(running), ...staged.keys()])].sort();
  const [key, setKey] = useState("");
  const [value, setValue] = useState("");
  const [picked, setPicked] = useState<boolean | null>(null);
  const [sealing, setSealing] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const busy = disabled || sealing;
  const typed = key.trim();
  const now = (name: string) => {
    const change = staged.get(name);
    return change !== undefined ? change.to : running[name];
  };
  const readable = whyReadable(typed, cluster);
  const secret = readable === null && (picked ?? !isText(now(typed)));
  const readableInEarlierVersions = [...staged.values()].filter((change) => isText(change.from) && isSecret(change.to)).map((change) => change.key);

  const clear = () => { setKey(""); setValue(""); setPicked(null); };
  const stageText = (name: string, to: string | null) => {
    setProblem(null);
    onStage({ var: { key: name, from: staged.get(name)?.from ?? running[name] ?? null, to } });
  };
  /** Seal `to` in this browser and stage it. Answers whether it was staged. */
  const stageSecret = async (name: string, to: string): Promise<boolean> => {
    setProblem(null);
    if (cluster === null) return false;
    const from = staged.get(name)?.from ?? running[name] ?? null;
    const held = stagedValue(service.edits, "sealed_identity")?.to ?? service.spec.container.sealed_identity ?? null;
    const identity: SealedIdentity = held ?? { organization: "standalone", environment: environmentId(namespace), service: crypto.randomUUID() };
    setSealing(true);
    try {
      const { sealValue } = await import("@ployz/sdk/authority");
      const sealedValue = sealValue(cluster, identity, name, jsonOnOneLine(to)).value;
      sealed.add(sealedDigest(sealedValue));
      const also: PatchEdit[] = held === null ? [{ sealed_identity: { from: service.spec.container.sealed_identity ?? null, to: identity } }] : [];
      onStage({ var: { key: name, from, to: sealedValue } }, also);
      return true;
    } catch (error) {
      setProblem(toErrorMessage(error, "That secret couldn't be sealed."));
      return false;
    } finally {
      setSealing(false);
    }
  };

  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold">Variables</h3>
      <ul className="flex flex-col gap-1">
        {keys.map((name) => {
          const change = staged.get(name);
          const shown = now(name);
          return (
            <li key={name} className="flex items-center gap-2 text-sm">
              <span className="min-w-0 shrink-0 font-mono text-xs">{name}</span>
              <span className={`min-w-0 flex-1 truncate font-mono text-xs ${shown === null ? "text-muted-foreground line-through" : ""}`}>
                {shownValue(shown ?? running[name])}
              </span>
              {change !== undefined ? <Badge variant="changed">{change.to === null ? "Unset" : "Staged"}</Badge> : null}
              {isText(shown) && shown !== "" && whyReadable(name, cluster) === null
                ? <Button variant="ghost" size="xs" disabled={busy} aria-label={`Make ${name} secret`} onClick={() => void stageSecret(name, shown)}>Make secret</Button> : null}
              {shown !== null && shown !== undefined
                ? <Button variant="ghost" size="xs" disabled={busy} onClick={() => stageText(name, null)}>Unset</Button> : null}
            </li>
          );
        })}
      </ul>
      {readableInEarlierVersions.length > 0 ? (
        <p className="text-xs text-warning">
          Earlier versions still show the old value of <span className="font-mono">{readableInEarlierVersions.join(", ")}</span>. Replace it if it was private.
        </p>
      ) : null}
      <div className="flex flex-col gap-2 rounded-md border p-2">
        <div className="flex gap-2">
          <Input aria-label="Variable name" className="font-mono" placeholder="KEY" value={key} disabled={busy} onChange={(event) => setKey(event.target.value)} />
          <Textarea aria-label="Variable value" rows={1} className={cn("max-h-40 min-h-8 min-w-0 py-1 font-mono", secret && "[-webkit-text-security:disc]")} placeholder="value"
            autoComplete="off" spellCheck={false} value={value} disabled={busy} onChange={(event) => setValue(event.target.value)} />
        </div>
        <div className="flex items-center justify-between gap-2">
          <Label className="flex items-center gap-2 text-sm font-normal">
            <Checkbox checked={secret} disabled={busy || readable !== null} onCheckedChange={(checked) => setPicked(checked === true)} /> Secret
          </Label>
          <Button variant="outline" size="sm" disabled={busy || typed === ""} onClick={() => {
            if (secret) return void stageSecret(typed, value).then((done) => { if (done) clear(); });
            stageText(typed, value);
            clear();
          }}>Set variable</Button>
        </div>
        {readable !== null ? <p className="text-xs text-muted-foreground">{readable}</p> : null}
        {problem !== null ? <p role="alert" className="text-sm text-destructive">{problem}</p> : null}
      </div>
      {isSecret(running[typed]) ? <p className="text-xs text-muted-foreground">{typed} holds a secret now. Setting it replaces it.</p> : null}
    </section>
  );
}

const SignedAt = Schema.fromJsonString(Schema.Struct({ signed_at: Schema.Number }));

/** When a kept version was signed, as its body says. */
const signedAt = (version: Signed) => Option.getOrNull(Option.map(Schema.decodeUnknownOption(SignedAt)(version.body), (body) => body.signed_at));

/** The signed versions each Server keeps of this Service, newest first, read from the first Server that answers. */
function Versions({ serviceId }: { serviceId: string }) {
  const versions = useQuery(serviceVersionsQuery(useFleet(), serviceId));
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-semibold">Versions</h3>
      {versions.data === undefined ? <p className="text-sm text-muted-foreground">Reading…</p>
        : versions.data.length === 0 ? <p className="text-sm text-muted-foreground">No signed version is kept yet.</p>
          : (
            <ul className="flex flex-col gap-1 text-sm">
              {versions.data.map((version) => {
                const first = version.signed[0];
                const at = first === undefined ? null : signedAt(first);
                return (
                  <li key={version.digest} className="flex justify-between gap-2">
                    <span className="truncate font-mono text-xs">{version.digest.slice(0, 19)}</span>
                    <span className="shrink-0 text-muted-foreground">
                      {at !== null ? new Date(at).toLocaleString() : ""}
                    </span>
                  </li>
                );
              })}
            </ul>
          )}
    </section>
  );
}
