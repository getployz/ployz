import type { ReactNode } from "react";
import type { VersionsDraft } from "@ployz/sdk";
import { ArrowRightIcon, BanIcon, LockIcon, PackageIcon, TriangleAlertIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { cn } from "#/lib/utils";
import type { PlannedPick } from "./deploy-tap";
import { ruleSource } from "./rule-summary";
import { withdrawnFrom } from "./source-step";

type Summary = VersionsDraft["summaries"][number];
type Row = Summary["rows"][number];
type Risk = Row["risk"];
type Mark = "added" | "changed" | "removed" | undefined;

export type ServiceNames = ReadonlyMap<string, string>;

const tone = { loss: "text-destructive", warning: "text-warning", none: "" } satisfies Record<Risk, string>;
const sign = (mark: Mark) => mark === "added" ? "+" : mark === "changed" ? "~" : mark === "removed" ? "−" : "";
const counted = (rows: readonly Row[]) => rows.filter((row) => row.shows.kind !== "note").length;

export function ServiceRows({ summary, names }: { summary: Summary; names: ServiceNames }) {
  const risky = summary.rows.filter((row) => row.risk !== "none");
  const rest = summary.rows.filter((row) => row.risk === "none");
  const count = counted(summary.rows);
  const line = (row: Row, index: number) => <ChangeRow key={index} row={row} summary={summary} names={names} />;
  return (
    <li className="flex flex-col text-sm">
      <Collapsible>
        <div className="flex min-h-7 items-center gap-2">
          <PackageIcon className="size-4 shrink-0 text-muted-foreground" />
          <span className="font-medium">{summary.service}</span>
          <span className="flex-1 text-muted-foreground">{count === 0 ? "" : count === 1 ? "1 change" : `${count} changes`}</span>
          {rest.length > 0 ? (
            <CollapsibleTrigger render={<Button variant="ghost" size="xs" />} className="group" aria-label={`Show ${summary.service}`}>
              <span className="group-data-panel-open:hidden">Show</span>
              <span className="hidden group-data-panel-open:inline">Hide</span>
            </CollapsibleTrigger>
          ) : null}
        </div>
        {risky.map(line)}
        {rest.length > 0 ? <CollapsibleContent className="flex flex-col">{rest.map(line)}</CollapsibleContent> : null}
      </Collapsible>
    </li>
  );
}

function ChangeRow({ row, summary, names }: { row: Row; summary: Summary; names: ServiceNames }) {
  const { shows, risk } = row;
  switch (shows.kind) {
    case "note":
      return <p className="py-1 pl-6 text-xs text-muted-foreground">{row.label}</p>;
    case "value":
      return (
        <Line row={row}>
          <span className="flex items-center gap-1.5 font-mono text-xs">
            {shows.before === undefined ? null : (
              <>
                <span className="text-muted-foreground">{shows.before}</span>
                <ArrowRightIcon className="size-3 text-muted-foreground" />
              </>
            )}
            <span className={tone[risk]}>{shows.after}</span>
          </span>
          {shows.digest === undefined ? null : <span className="font-mono text-xs text-muted-foreground">{shows.digest.slice(0, 7)}</span>}
          {shows.full === undefined ? null : <CopyButton value={shows.full} label={row.label === "Commit" ? "Copy commit" : "Copy digest"} size="icon-xs" title={shows.full} />}
        </Line>
      );
    case "chips":
      return (
        <Line row={row}>
          {shows.chips.map((chip) => (
            <Badge key={`${chip.mark ?? ""}${chip.text}`} variant="outline" className="font-mono">
              {chip.sealed ? <LockIcon data-icon="inline-start" /> : null}
              {sign(chip.mark)}{chip.text}
              {chip.sealed && row.label === "Variables" ? sealedFrom(summary, chip.text, names) : null}
            </Badge>
          ))}
        </Line>
      );
    case "ports":
      return (
        <div className="flex flex-col">
          <Line row={row} />
          <div className="pl-6">
            <Table className="font-mono text-xs">
              <TableHeader>
                <TableRow>
                  <TableHead>Hostname</TableHead>
                  <TableHead>Port</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shows.ports.map((port) => (
                  <TableRow key={`${port.mark ?? ""}${port.hostname}:${port.public}/${port.protocol}`} className={cn(port.mark === "removed" && "text-muted-foreground line-through")}>
                    <TableCell>{sign(port.mark)}{port.hostname}</TableCell>
                    <TableCell>{port.protocol} {port.public} → {port.container}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        </div>
      );
    case "configs":
      return (
        <Collapsible>
          <Line row={row}>
            {shows.files.map((file) => <span key={file.name} className="font-mono text-xs">{sign(file.mark)}{file.name}</span>)}
            {shows.files.some((file) => file.lines.length > 0) ? (
              <CollapsibleTrigger render={<Button variant="link" size="xs" />} className="group">
                <span className="group-data-panel-open:hidden">View diff</span>
                <span className="hidden group-data-panel-open:inline">Hide diff</span>
              </CollapsibleTrigger>
            ) : null}
          </Line>
          <CollapsibleContent>
            <pre className="ml-6 overflow-auto rounded-md bg-muted px-3 py-2 font-mono text-xs">
              {shows.files.filter((file) => file.lines.length > 0).map((file) => (
                <span key={file.name} className="block">
                  <span className="block text-muted-foreground">{file.name}</span>
                  {file.lines.map((line, index) => (
                    <span key={index} className={cn("block", line.sign === "removed" && "text-destructive", (line.sign === "kept" || line.sign === "gap") && "text-muted-foreground")}>
                      {line.sign === "gap" ? "…" : `${line.sign === "added" ? "+" : line.sign === "removed" ? "-" : " "} ${line.text}`}
                      {line.unterminated ? <BanIcon role="img" aria-label="No newline at end of file" className="ml-1 inline size-3 align-middle text-muted-foreground" /> : null}
                    </span>
                  ))}
                </span>
              ))}
            </pre>
          </CollapsibleContent>
        </Collapsible>
      );
  }
}

export type RiskLine = { key: string; subject: string; label: string; risk: Exclude<Risk, "none">; detail?: string | undefined };

const riskyRows = (draft: VersionsDraft | null) =>
  (draft?.summaries ?? []).flatMap((summary) => summary.rows.filter((row) => row.risk !== "none").map((row) => ({ summary, row })));

export const hasRisk = (draft: VersionsDraft | null, picks: readonly PlannedPick[], extra: readonly RiskLine[]) =>
  extra.length > 0 || picks.length > 0 || draft?.source !== undefined || riskyRows(draft).length > 0;

export function RiskyLines({ draft, names, picks, extra }: { draft: VersionsDraft | null; names: ServiceNames; picks: readonly PlannedPick[]; extra: readonly RiskLine[] }) {
  const rows = riskyRows(draft).sort((a, b) => Number(b.row.risk === "loss") - Number(a.row.risk === "loss"));
  const rule = draft?.source?.summary;
  return (
    <ul aria-label="Risky changes" className="flex flex-col text-sm">
      {extra.filter((line) => line.risk === "loss").map((line) => <RiskRow key={line.key} line={line} />)}
      {rows.map(({ summary, row }, index) => (
        <li key={`${summary.service}:${index}`}>
          <ChangeRow row={{ ...row, subject: row.subject ?? summary.service }} summary={summary} names={names} />
        </li>
      ))}
      {extra.filter((line) => line.risk !== "loss").map((line) => <RiskRow key={line.key} line={line} />)}
      {picks.map((pick) => (
        <li key={`pick:${pick.builder_service}`}>
          <Line row={{ risk: "warning", subject: pick.builder_service, label: "Commit" }}>
            <span className="flex items-center gap-1.5 font-mono text-xs">
              {pick.running === null || pick.running === undefined ? null : (
                <>
                  <span className="text-muted-foreground">{pick.running.slice(0, 7)}</span>
                  <ArrowRightIcon className="size-3 text-muted-foreground" />
                </>
              )}
              <span className="text-warning">{pick.commit.slice(0, 7)}</span>
            </span>
          </Line>
        </li>
      ))}
      {rule === undefined ? null : (
        <li>
          <Line row={{ risk: "warning", label: "Automatic deploys" }}>
            <span className="font-mono text-xs text-muted-foreground">{ruleSource(rule)}</span>
          </Line>
          {draft === null || withdrawnFrom(draft).length === 0 ? null : (
            <Line row={{ risk: "warning", label: "Takes services off" }}>
              <span className="font-mono text-xs text-muted-foreground">{withdrawnFrom(draft).join(", ")}</span>
            </Line>
          )}
        </li>
      )}
    </ul>
  );
}

function RiskRow({ line }: { line: RiskLine }) {
  return (
    <li>
      <Line row={line}>{line.detail === undefined ? undefined : <span className="font-mono text-xs text-muted-foreground">{line.detail}</span>}</Line>
    </li>
  );
}

function Line({ row, children }: { row: Pick<Row, "risk" | "subject" | "label">; children?: ReactNode }) {
  const risky = row.risk !== "none";
  return (
    <div className="flex min-h-7 flex-wrap items-center gap-x-2 gap-y-1 py-0.5">
      <span className="flex w-4 shrink-0 justify-center">
        {risky ? <TriangleAlertIcon className={cn("size-3.5", tone[row.risk])} /> : null}
      </span>
      <span className={cn("flex shrink-0 items-baseline gap-2", tone[row.risk])}>
        {row.subject === undefined ? null : <span className={cn("font-mono text-xs", !risky && "text-muted-foreground")}>{row.subject}</span>}
        <span>{row.label}</span>
      </span>
      {children === undefined ? null : <span className="ml-auto flex flex-wrap items-center justify-end gap-x-2 gap-y-1">{children}</span>}
    </div>
  );
}

const escaped = (text: string) => text.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, (c) => `\\u{${c.codePointAt(0)?.toString(16)}}`);

function sealedFrom(summary: Summary, name: string, names: ServiceNames) {
  const parts = summary.variables.find((variable) => variable.name === name)?.value ?? [];
  const labels = parts.flatMap((part) => {
    if (part.kind !== "sealed") return [];
    const from = part.service ?? (part.service_id === undefined ? undefined : names.get(part.service_id) ?? "another service");
    const words = [part.key === name ? null : `as ${escaped(part.key)}`, from === undefined || from === summary.service ? null : `from ${from}`];
    const label = words.filter((word) => word !== null).join(" ");
    return label === "" ? [] : [label];
  });
  return labels.length === 0 ? null : <span className="font-sans text-muted-foreground">{labels.join(", ")}</span>;
}
