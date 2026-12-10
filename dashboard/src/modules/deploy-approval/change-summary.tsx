import { type ReactNode, useState } from "react";
import type { VersionsDraft } from "@ployz/sdk";
import { GitBranchIcon, GitCommitHorizontalIcon, TriangleAlertIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { type ServiceNames, ServiceRows } from "./change-rows";
import type { PlannedPick } from "./deploy-tap";


export function ChangeList({ draft, names, rule, picks = [] }: {
  draft: VersionsDraft | null; names: ServiceNames; rule?: { label: string; details: ReactNode };
  picks?: readonly PlannedPick[];
}) {
  const [open, setOpen] = useState(false);
  const summaries = draft?.summaries ?? [];
  const ruled = (draft?.source?.summary.services ?? [])
    .flatMap(({ name, host }) => host === undefined || host.length === 0 ? [] : [`${name}: ${host.join(", ")}`]);
  return (
    <ul aria-label="Changes" className="flex min-h-0 flex-col gap-2.5 overflow-y-auto rounded-lg border p-3">
      {picks.map((pick) => <PickRows key={`pick:${pick.builder_service}`} pick={pick} />)}
      {summaries.map((summary) => <ServiceRows key={`service:${summary.service}`} summary={summary} names={names} />)}
      {rule === undefined ? null : (
        <li className="flex flex-col text-sm">
          <div className="flex items-center gap-3">
            <span className="flex text-muted-foreground [&_svg]:size-4"><GitBranchIcon /></span>
            <span className="shrink-0">Automatic deploys</span>
            <span className="min-w-0 flex-1 text-right text-muted-foreground">{rule.label}</span>
            <Button type="button" variant="link" className="h-auto p-0 text-muted-foreground" aria-expanded={open}
              aria-label={`${open ? "Hide" : "Show"} Automatic deploys`} onClick={() => setOpen(!open)}>
              {open ? "Hide" : "Show"}
            </Button>
          </div>
          {open ? <div className="mt-3 border-t pt-3">{rule.details}</div> : null}
        </li>
      )}
      {ruled.map((line) => (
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
