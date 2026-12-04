import { type ReactNode, useState } from "react";
import type { VersionsDraft } from "@ployz/sdk";
import { GitBranchIcon, GitCommitHorizontalIcon, LockIcon, PackageIcon, TriangleAlertIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import type { PlannedPick } from "./deploy-tap";

type Summary = VersionsDraft["summaries"][number];
type Variable = Summary["variables"][number];
type Part = Variable["value"][number];

export type ServiceNames = ReadonlyMap<string, string>;

const SHOWN_VARIABLES = 6;

export function ChangeList({ draft, names, rule, picks = [] }: {
  draft: VersionsDraft | null; names: ServiceNames; rule?: { label: string; details: ReactNode };
  picks?: readonly PlannedPick[];
}) {
  const [open, setOpen] = useState<string | null>(null);
  const summaries = draft?.summaries ?? [];
  const notable = new Set([
    ...draft?.confirm ?? [],
    ...[...summaries.map(({ service, host }) => ({ name: service, host })), ...draft?.source?.summary.services ?? []]
      .flatMap(({ name, host }) => host === undefined || host.length === 0 ? [] : [`${name}: ${host.join(", ")}`]),
  ]);
  const row = (key: string, icon: ReactNode, name: string, change: string, details: ReactNode) => (
    <li key={key} className="flex flex-col text-sm">
      <div className="flex items-center gap-3">
        <span className="flex text-muted-foreground [&_svg]:size-4">{icon}</span>
        <span className="shrink-0">{name}</span>
        <span className="min-w-0 flex-1 text-right text-muted-foreground">{change}</span>
        <Button type="button" variant="link" className="h-auto p-0 text-muted-foreground" aria-expanded={open === key}
          aria-label={`${open === key ? "Hide" : "Show"} ${name}`} onClick={() => setOpen(open === key ? null : key)}>
          {open === key ? "Hide" : "Show"}
        </Button>
      </div>
      {open === key ? <div className="mt-3 border-t pt-3">{details}</div> : null}
    </li>
  );
  return (
    <ul className="flex min-h-0 flex-col gap-2.5 overflow-y-auto rounded-lg border p-3">
      {picks.map((pick) => <PickRows key={`pick:${pick.builder_service}`} pick={pick} />)}
      {summaries.map((summary) => row(`service:${summary.service}`, <PackageIcon />, summary.service, summary.changes.join(" · "),
        <ServiceSummary summary={summary} names={names} />))}
      {rule === undefined ? null : row("rule:", <GitBranchIcon />, "Automatic deploys", rule.label, rule.details)}
      {[...notable].map((line) => (
        <li key={`warning:${line}`} className="flex items-center gap-3 text-sm">
          <span className="flex text-warning [&_svg]:size-4"><TriangleAlertIcon /></span>
          <span className="min-w-0 flex-1 break-all">{line}</span>
        </li>
      ))}
    </ul>
  );
}

const short = (commit: string) => commit.slice(0, 7);

function PickRows({ pick }: { pick: PlannedPick }) {
  const services = [pick.builder_service, ...pick.run_services.filter((service) => service !== pick.builder_service)];
  return services.map((service) => (
    <li key={service} className="flex flex-col text-sm">
      <div className="flex items-center gap-3">
        <span className="flex text-muted-foreground [&_svg]:size-4"><GitCommitHorizontalIcon /></span>
        <span className="shrink-0">{service}</span>
        <span className="min-w-0 flex-1 text-right text-muted-foreground">
          Commit {pick.running === null || pick.running === undefined ? null : <><span className="font-mono">{short(pick.running)}</span> → </>}
          <span className="font-mono">{short(pick.commit)}</span>
        </span>
      </div>
      {service === pick.builder_service && pick.auto_deploy ? <span className="text-right text-xs text-muted-foreground">Next push replaces it</span> : null}
    </li>
  ));
}

function ServiceSummary({ summary, names }: { summary: Summary; names: ServiceNames }) {
  const { image, source } = summary;
  return (
    <dl className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-4 gap-y-3 text-sm">
      {source !== undefined ? (
        <Row label="Source">
          <span className="truncate font-mono" title={source.repository}>{source.repository}</span>
          <div className="flex items-center gap-1 text-muted-foreground">
            <span className="font-mono text-xs">{source.source.git_ref} · {source.source.commit.slice(0, 7)}</span>
            <CopyButton value={source.source.commit} label="Copy commit" />
          </div>
        </Row>
      ) : (
        <Row label="Image">
          <div className="flex min-w-0 items-center gap-2">
            <span className="truncate font-mono" title={image.repository}>{image.repository}{image.tag === undefined ? "" : `:${image.tag}`}</span>
            {image.was === undefined ? null : <Badge variant="outline">was {image.was}</Badge>}
          </div>
          {image.digest === undefined ? null : (
            <div className="flex items-center gap-1 text-muted-foreground">
              <span className="font-mono text-xs">{image.digest.slice(0, 12)}</span>
              <CopyButton value={`sha256:${image.digest}`} label="Copy digest" />
            </div>
          )}
        </Row>
      )}
      {summary.variables.length === 0 ? null : (
        <Row label="Variables"><Variables variables={summary.variables} service={summary.service} names={names} /></Row>
      )}
      {summary.storage.length === 0 ? null : (
        <Row label="Storage">
          {summary.storage.map((mount) => (
            <div key={mount.target} className="flex min-w-0 flex-wrap items-center gap-x-2">
              <span className="font-mono">{mount.volume}</span>
              <span className="text-muted-foreground">at</span>
              <span className="font-mono break-all">{mount.target}</span>
              {mount.subpath === undefined ? null : <span className="text-muted-foreground">subpath <span className="font-mono">{mount.subpath}</span></span>}
              {mount.read_only ? <span className="text-muted-foreground">read-only</span> : null}
              {mount.fresh ? <Badge variant="outline">New</Badge>
                : <Badge variant={mount.confirm ? "warning" : "outline"}>{mount.data}</Badge>}
            </div>
          ))}
        </Row>
      )}
      {summary.placement === undefined ? null : <Row label="Placement">{summary.placement}</Row>}
      {summary.command === undefined ? null : <Row label="Command"><span className="font-mono text-xs break-all">{summary.command}</span></Row>}
      {summary.health === undefined ? null : <Row label="Health check">{summary.health}</Row>}
      {summary.host.length === 0 ? null : <Row label="Host access">{summary.host.map((line) => <span key={line} className="font-mono text-xs">{line}</span>)}</Row>}
      {summary.other.length === 0 ? null : (
        <Row label="Other">{summary.other.map((line) => <span key={line} className="font-mono text-xs break-all">{line}</span>)}</Row>
      )}
    </dl>
  );
}

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="flex min-w-0 flex-col gap-1">{children}</dd>
    </>
  );
}

function Variables({ variables, service, names }: { variables: readonly Variable[]; service: string; names: ServiceNames }) {
  const row = (variable: Variable) => (
    <div key={variable.name} className="flex min-w-0 items-center gap-2">
      <span className={`shrink-0 font-mono text-xs ${variable.change === "removed" ? "text-muted-foreground line-through" : ""}`}>{variable.name}</span>
      <span className="flex min-w-0 items-center gap-1 truncate font-mono text-xs text-muted-foreground">
        {variable.value.map((part, index) => <ValuePart key={index} part={part} name={variable.name} service={service} names={names} />)}
      </span>
      {variable.change === undefined ? null : <Badge variant="outline" className="ml-auto">{variable.change === "added" ? "Added" : variable.change === "changed" ? "Changed" : "Removed"}</Badge>}
    </div>
  );
  if (variables.length <= SHOWN_VARIABLES) return <>{variables.map(row)}</>;
  return (
    <Collapsible className="flex flex-col gap-1">
      {variables.slice(0, SHOWN_VARIABLES - 1).map(row)}
      <CollapsibleContent className="flex flex-col gap-1">{variables.slice(SHOWN_VARIABLES - 1).map(row)}</CollapsibleContent>
      <CollapsibleTrigger className="group w-fit text-left text-muted-foreground hover:text-foreground">
        <span className="group-data-panel-open:hidden">Show {variables.length - SHOWN_VARIABLES + 1} more</span>
        <span className="hidden group-data-panel-open:inline">Show fewer</span>
      </CollapsibleTrigger>
    </Collapsible>
  );
}

function ValuePart({ part, name, service, names }: { part: Part; name: string; service: string; names: ServiceNames }) {
  if (part.kind === "text") return <span className="truncate" title={part.text}>{part.text}</span>;
  const from = part.service ?? (part.service_id === undefined ? undefined : names.get(part.service_id) ?? "another service");
  const label = [part.key === name ? null : part.key, from === service ? null : from].filter((word) => word !== null && word !== undefined).join(" from ");
  return (
    <Badge variant="secondary" className="font-sans">
      <LockIcon data-icon="inline-start" />
      {label === "" ? "Sealed" : label}
    </Badge>
  );
}
