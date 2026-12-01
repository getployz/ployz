import type { ReactNode } from "react";
import type { VersionsDraft } from "@ployz/sdk";
import { ChevronRightIcon, LockIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { Badge } from "#/components/ui/badge";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";

type Summary = VersionsDraft["summaries"][number];
type Variable = Summary["variables"][number];
type Part = Variable["value"][number];

/** Each Service's name by its Ployz Cloud ID, for a Sealed value authored on a Service this Deploy doesn't sign. */
export type ServiceNames = ReadonlyMap<string, string>;

const SHOWN_VARIABLES = 6;

/** What changes, a few words, for a title's line: `New service` or each difference from what runs, or how many services. */
export function changeLine({ summaries }: VersionsDraft) {
  const [only] = summaries;
  if (summaries.length === 1 && only !== undefined) return only.changes.join(" · ");
  const count = (base: string) => summaries.filter((summary) => summary.base === base).length;
  return [`${count("new")} new`, `${count("update")} updated`, `${count("unknown")} changed`]
    .filter((part) => !part.startsWith("0 ")).join(" · ");
}

/**
 * What a passkey signs, in words first: each Service's change, its image, variables, storage, placement and health
 * check, all read from the draft the passkey signs. The exact text it signs stays one click away.
 */
export function ChangeSummaryList({ draft, names }: { draft: VersionsDraft; names: ServiceNames }) {
  const many = draft.summaries.length > 1;
  return (
    <div className="flex flex-col gap-4">
      {draft.summaries.map((summary) => many ? (
        <Collapsible key={summary.service} className="rounded-lg border">
          <CollapsibleTrigger className="group flex w-full items-center gap-2 p-3 text-left text-sm">
            <ChevronRightIcon aria-hidden className="size-3.5 shrink-0 text-muted-foreground transition-transform group-data-panel-open:rotate-90" />
            <span className="font-medium">{summary.service}</span>
            <span className="truncate text-muted-foreground">{summary.changes.join(" · ")}</span>
          </CollapsibleTrigger>
          <CollapsibleContent>
            <div className="border-t p-3">
              <ServiceSummary summary={summary} names={names} />
            </div>
          </CollapsibleContent>
        </Collapsible>
      ) : <ServiceSummary key={summary.service} summary={summary} names={names} />)}
      <NeedsYes draft={draft} />
      <Collapsible>
        <CollapsibleTrigger className="group flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
          <ChevronRightIcon aria-hidden className="size-3.5 transition-transform group-data-panel-open:rotate-90" />
          Exact text your passkey signs
        </CollapsibleTrigger>
        <CollapsibleContent>
          <ul aria-label="What your passkey signs" className="mt-3 flex flex-col gap-1 rounded-lg bg-muted p-3 font-mono text-xs whitespace-pre-wrap break-all">
            {draft.lines.map((line, index) => <li key={index}>{line}</li>)}
          </ul>
        </CollapsibleContent>
      </Collapsible>
    </div>
  );
}

/** One Service's sections, each shown only when it has something to say. */
function ServiceSummary({ summary, names }: { summary: Summary; names: ServiceNames }) {
  const { image } = summary;
  return (
    <dl className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-4 gap-y-3 text-sm">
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
              {mount.read_only ? <span className="text-muted-foreground">read-only</span> : null}
              {mount.fresh ? <Badge variant="outline">New, empty</Badge>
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

/** The first few variables, with the rest behind a toggle so a long list stays short. */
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

/** Text as it is; a Sealed value as a lock chip naming where it was authored, never its ID. */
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

/** The data a person must say yes to before the passkey signs. */
function NeedsYes({ draft }: { draft: VersionsDraft }) {
  if (draft.confirm.length === 0) return null;
  return (
    <div className="flex flex-col gap-1 text-sm">
      <p className="font-medium">Needs your yes</p>
      <ul aria-label="Data your passkey says yes to" className="flex flex-col gap-1 font-mono text-xs whitespace-pre-wrap break-all">
        {draft.confirm.map((line, index) => <li key={index}>{line}</li>)}
      </ul>
      <p className="text-muted-foreground">Approving says yes to this data.</p>
    </div>
  );
}
