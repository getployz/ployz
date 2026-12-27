import type { PatchConflict } from "@ployz/sdk";
import { useParams } from "@tanstack/react-router";
import { Schema } from "effect";
import { Fragment, useEffect, useRef, useState } from "react";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { pieces } from "#/modules/drafts/patch-change";
import { pendingImage } from "#/modules/drafts/staged-source";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { CanvasInspectorHeader } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import { type Checked, firstCopiesOf, type Review } from "../deploy-plan";
import { type ServiceSummary, summarizeDeploy } from "../deploy-summary";
import { useServerName } from "../live-cluster-provider";
import { startedBy } from "../push-rules";
import type { Deploy } from "../use-deploy";
import { ConfigContents } from "./config-contents";
import { PushLines } from "./push-lines";
import { SignedLines, Warning } from "./signed-lines";

const isVarField = Schema.is(Schema.Struct({ var: Schema.Struct({ key: Schema.String }) }));
const isConfigField = Schema.is(Schema.Struct({ config: Schema.Struct({ name: Schema.String }) }));
const isVolumeField = Schema.is(Schema.Struct({ volume: Schema.Struct({ target: Schema.String }) }));

/** Why a staged change can't deploy, as `ployz diff` words it. */
function conflictWords(conflict: PatchConflict, unanswered: string): string {
  switch (conflict.kind.conflict) {
    case "moved": {
      const { field } = conflict.kind;
      const named = isVarField(field) ? `variable ${field.var.key}`
        : isConfigField(field) ? `config file ${field.config.name}`
        : isVolumeField(field) ? `volume at ${field.volume.target}` : field.replaceAll("_", " ");
      return `Its ${named} changed on the servers since this was staged. Discard changes to ${conflict.service}, then set them again.`;
    }
    case "mixed": return `Its copies run ${conflict.kind.versions} different specs.`;
    case "gone": return "No server runs it any longer.";
    case "unread": return `can't deploy until ${unanswered} answers: it may already run there or share a domain with a service there.`;
    case "taken": return "A running service already has this name.";
    case "update_only": return "Its update settings deploy only with a change that starts a new copy.";
    case "one_writer": return `Its volume ${conflict.kind.volume} takes one writer, so it runs one replica. Set its replicas to 1.`;
    case "in_use": return `${conflict.kind.by} uses volume ${conflict.kind.volume}, and only one service can.`;
    case "invalid_configs": return `Its config files and mounts don't agree: ${conflict.kind.why}`;
    case "renamed": return `The servers run it under this name, but the change was staged for ${conflict.kind.staged}. Discard it and stage it again.`;
  }
}

/** What the next Deploy signs, anything wrong with it first. Staging that changes while it is open waits; a Server that stops answering doesn't. */
export function DeployDetails({ namespace, deploy }: { namespace: string; deploy: Deploy }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const [shown, setShown] = useState(() => deploy.review());
  const [checked, setChecked] = useState<Checked | null>(null);
  if (shown !== null && shown.silent.join() !== deploy.silent.join()) {
    setShown(deploy.review(shown));
    setChecked(null);
  }
  const check = useRef(deploy.check);
  useEffect(() => {
    if (shown === null) return;
    let open = true;
    void check.current(shown).then((answer) => { if (open) setChecked(answer); });
    return () => { open = false; };
  }, [shown]);
  if (shown === null) return null;
  const { prepared, warnings, silent } = shown;
  const { pending } = deploy;
  const turnsOn = prepared.kind === "ready" ? prepared.turnsOn : null;
  return (
    <div className="flex h-full flex-col">
      <CanvasInspectorHeader params={params}><h2 className="truncate text-base font-semibold">{turnsOn === null ? "Staged changes" : "Turn on deploy on push"}</h2></CanvasInspectorHeader>
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto p-4 text-sm">
        {prepared.kind === "nothing" ? <p className="text-muted-foreground">Every server that answered already runs this.</p> : null}
        {prepared.kind === "conflicts" ? (
          <ul role="alert" className="flex flex-col gap-1 text-destructive">
            {prepared.conflicts.map((conflict, index) => (
              <li key={index}><span className="font-medium">{conflict.service}</span> {conflictWords(conflict, silent.join(", "))}</li>
            ))}
          </ul>
        ) : null}
        {checked === null || checked.pinned.ok ? null : <p role="alert" className="text-destructive">{checked.pinned.why}</p>}
        {warnings.map((words, index) => <Warning key={index}>{pieces(words)}</Warning>)}
        {checked === null || checked.affected === null ? null : <Warning>{checked.affected}</Warning>}
        {checked === null || checked.settingsBack.length === 0 ? null : (
          <p>Rolling back {new Intl.ListFormat("en").format(checked.settingsBack)} also brings back the settings {checked.settingsBack.length === 1 ? "it" : "they"} had then.</p>
        )}
        {checked === null || prepared.kind !== "ready" ? null
          : <PushLines push={checked.push} landing={prepared} />}
        {turnsOn === null ? null : <TurnsOnLines checked={checked} branch={turnsOn.branch} />}
        {prepared.kind === "ready" && turnsOn === null ? (
          <ul className="flex flex-col gap-2" aria-label="Changes">
            {summarizeDeploy(shown.signs, prepared.lines).map((summary) => (
              <ServiceChange key={summary.key} namespace={namespace} review={shown} checked={checked} summary={summary} />
            ))}
          </ul>
        ) : null}
      </div>
      {prepared.kind === "ready" ? (
        <div className="flex shrink-0 flex-col gap-2 border-t p-4">
          {deploy.problem === null ? null : <ProblemAlert problem={deploy.problem} organizationSlug={params.organizationSlug} from="deploy" />}
          <Button className="self-end" disabled={checked === null || !checked.pinned.ok || !checked.push.ok || pending} onClick={() => { if (checked !== null) deploy.sign(shown, checked); }}>
            {checked === null || pending ? <Spinner data-icon="inline-start" /> : null}
            Deploy
          </Button>
        </div>
      ) : null}
    </div>
  );
}

const coveredBy = (checked: Checked | null) => checked?.push.ok === true ? checked.push.summaries.flatMap(({ services }) => services) : [];

/** What a branch turned on again ships now, and how each of its Services builds. */
function TurnsOnLines({ checked, branch }: { checked: Checked | null; branch: string }) {
  const services = checked?.push.ok === true ? startedBy(checked.push.summaries) : [];
  if (services.length === 0) return null;
  return (
    <>
      <p>Deploys the newest commit on <span className="font-mono text-xs wrap-anywhere">{branch}</span> now.</p>
      <ul className="flex flex-col gap-2" aria-label="Services">
        {services.map(({ name, builds }) => <li key={name} className="wrap-anywhere"><span className="font-medium">{name}</span>: {builds}</li>)}
      </ul>
    </>
  );
}

/** One Service's line, which opens onto everything signed for it. */
function ServiceChange({ namespace, review: { prepared, running }, checked, summary: { service, removed, changes, lines } }: {
  namespace: string;
  review: Review;
  checked: Checked | null;
  summary: ServiceSummary;
}) {
  const serverName = useServerName();
  if (prepared.kind !== "ready") return null;
  const specs = prepared.specs.filter((spec) => spec.name === service);
  const builds = prepared.added.some(({ spec }) => spec.name === service) ? coveredBy(checked).find(({ name }) => name === service)?.builds : undefined;
  const pinned = checked?.pinned.ok === true ? checked.pinned.specs.filter((spec) => spec.name === service) : [];
  return (
    <li>
      <details>
        <summary className="cursor-pointer wrap-anywhere">
          <span className="font-medium">{service}</span>:{" "}
          <span className={removed ? "text-destructive" : undefined}>
            {changes.map((words, index) => <Fragment key={index}>{index === 0 ? null : ", "}{pieces(words)}</Fragment>)}
          </span>
        </summary>
        <div className="flex flex-col gap-2 py-2 pl-4">
          <SignedLines lines={lines.filter((line) => line.kind !== "field" || line.to !== pendingImage(service))} />
          {builds === undefined ? null : <p>Builds {builds}</p>}
          {pinned.map(({ container }) => <p key={container.image}>Runs <span className="font-mono text-xs break-all">{container.image}</span></p>)}
          {Object.entries(firstCopiesOf(namespace, specs, running)).map(([volume, server]) => (
            <p key={volume}>New volume <span className="font-mono text-xs break-all">{volume}</span> on {serverName(server)}</p>
          ))}
          <ConfigContents files={prepared.files.filter((file) => file.service === service)} />
        </div>
      </details>
    </li>
  );
}
