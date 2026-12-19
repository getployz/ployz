import { type ComponentProps, type KeyboardEvent, type MouseEvent, type ReactNode, useState } from "react";
import { Link, useNavigate, useParams } from "@tanstack/react-router";
import { CloudOffIcon, TriangleAlertIcon } from "lucide-react";
import { Badge } from "#/components/ui/badge";
import { Item, ItemActions, ItemGroup, ItemContent, ItemDescription, ItemMedia, ItemTitle } from "#/components/ui/item";
import { Popover, PopoverContent, PopoverTitle, PopoverTrigger } from "#/components/ui/popover";
import { RelativeTime, RunningTime } from "#/components/relative-time";
import { Skeleton } from "#/components/ui/skeleton";
import { ENVIRONMENT_ROUTE_FROM, ENVIRONMENT_SERVICE_ROUTE_TO, type EnvironmentRouteParams } from "#/lib/environment-routes";
import { cn } from "#/lib/utils";
import { SERVICE_PAGES, type ServicePage } from "../../_canvas/services/$serviceId/-components/service-pages";
import { issuesLabel, issuesTone, leadIssue, stagedWord, type DeployChipState, type RuntimeLine, type ServiceIssue, type StagedColour, type Tone } from "./node-status";
import { type ReviewLifecycleKind } from "#/modules/config-store/store-view-types";

/** Pink keys on `data-changed`, as the no-hand-drawn-staged lint rule requires, so a tray using `surface` sets it too. */
export const STAGED_CLASSES = {
  changed: { surface: "data-[changed=true]:border-changed-border data-[changed=true]:bg-changed-soft data-[changed=true]:text-changed-deep", name: "" },
  destructive: { surface: "border-destructive-border bg-destructive-soft text-destructive", name: "line-through" },
} satisfies Record<StagedColour, { surface: string; name: string }>;

/** A crash: an explosion off the ground, like the one Railway draws. */
function CrashedIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" className={className} aria-hidden>
      <path d="M2.5 20.5 6 15.5 3 11.5l5 .5-1-5.5 4 3.5 1-5.5 1.8 5.3L18 5.5l-.8 5.8 4.3-.4-3.1 4.6 3.1 5" />
      <path d="M8.5 20.5l1.6-3.6 1.6 1.4 1.4-2.8 1.3 1.6 1.1 3.4" />
      <path d="M1.5 20.5h21" />
    </svg>
  );
}

const DOTS = {
  ok: "bg-success ring-4 ring-success-soft",
  warn: "bg-warning ring-4 ring-warning-soft",
  bad: "bg-destructive ring-4 ring-destructive-soft",
  quiet: "bg-muted-foreground",
  idle: "border-[1.5px] border-muted-foreground",
  pending: "animate-pulse border-[1.5px] border-muted-foreground",
} satisfies Partial<Record<Tone, string>>;

const WORDS = {
  ok: "text-success", warn: "text-warning", bad: "text-destructive", crashed: "text-destructive",
  quiet: "text-muted-foreground", idle: "text-muted-foreground", pending: "text-muted-foreground", unreachable: "text-muted-foreground",
} satisfies Record<Tone, string>;

/** A status line's mark: a dot in its tone, the explosion for a crash, a cloud-off icon when the Servers can't be reached. */
function StatusMark({ tone }: { tone: Tone }) {
  if (tone === "crashed") return <CrashedIcon className="size-4 shrink-0 text-destructive" />;
  if (tone === "unreachable") return <CloudOffIcon className="size-3.5 shrink-0 text-muted-foreground" />;
  return <span className={cn("size-2 shrink-0 rounded-full", DOTS[tone])} />;
}

/** "OOM" alone, "OOM +1" beside other issues, else the count. */
export function issuesText(issues: readonly ServiceIssue[]) {
  const lead = leadIssue(issues);
  return lead === undefined ? String(issues.length) : issues.length > 1 ? `${lead.label} +${issues.length - 1}` : lead.label;
}

/** What runs now, in one word (grey with its age when it isn't current), ending in the node's ⚠. */
export function StatusLine({ status, children, className }: {
  status: Pick<RuntimeLine, "word" | "tone" | "since">;
  children?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("flex min-w-0 items-center gap-2", className)}>
      <StatusMark tone={status.tone} />
      {status.tone === "pending"
        ? <Skeleton className="h-3 w-20" aria-label="Checking" />
        : <span className={cn("min-w-0 truncate", WORDS[status.tone])}>
            {status.word}{status.since ? <> <RelativeTime date={status.since} /></> : null}
          </span>}
      {children}
    </div>
  );
}

const stop = (event: MouseEvent | KeyboardEvent) => {
  event.preventDefault();
  event.stopPropagation();
};

export function IssuesBadge({
  issues,
  serviceId,
  params,
  navigate,
}: {
  issues: readonly ServiceIssue[];
  serviceId: string;
  params?: EnvironmentRouteParams;
  navigate?: ReturnType<typeof useNavigate>;
}) {
  if (issues.length === 0) return null;
  return params && navigate
    ? <IssuesBadgeView issues={issues} serviceId={serviceId} params={params} navigate={navigate} />
    : <IssuesBadgeStandalone issues={issues} serviceId={serviceId} />;
}

function IssuesBadgeStandalone({ issues, serviceId }: { issues: readonly ServiceIssue[]; serviceId: string }) {
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const navigate = useNavigate();
  return <IssuesBadgeView issues={issues} serviceId={serviceId} params={params} navigate={navigate} />;
}

function IssuesBadgeView({
  issues,
  serviceId,
  params,
  navigate,
}: {
  issues: readonly ServiceIssue[];
  serviceId: string;
  params: EnvironmentRouteParams;
  navigate: ReturnType<typeof useNavigate>;
}) {
  const [open, setOpen] = useState(false);
  // A list that dropped to one issue and grew again would otherwise reopen on its own.
  if (open && issues.length < 2) setOpen(false);
  const [first] = issues;
  if (first === undefined) return null;
  const badge = { variant: issuesTone(issues) === "bad" ? "destructive" : "warning", className: "nodrag nopan ml-auto cursor-pointer hover:underline", "aria-label": issuesLabel(issues) } satisfies ComponentProps<typeof Badge>;
  const content = <><TriangleAlertIcon data-icon="inline-start" />{issuesText(issues)}</>;
  const destination = (tab: ServicePage) => ({
    to: ENVIRONMENT_SERVICE_ROUTE_TO,
    params: { ...params, serviceId },
    search: { tab },
    resetScroll: false,
  });
  if (issues.length === 1) {
    return <Badge {...badge} role="link" tabIndex={0} onClick={(event) => { stop(event); void navigate(destination(first.tab)); }}
      onKeyDown={(event) => { if (event.key === "Enter" || event.key === " ") { stop(event); void navigate(destination(first.tab)); } }}>{content}</Badge>;
  }
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger nativeButton={false} render={<Badge {...badge} />} onClick={stop}>{content}</PopoverTrigger>
      {/* The list portals out of the card, but its clicks still bubble to the card's link in React. */}
      <PopoverContent align="end" onClick={(event) => event.stopPropagation()}>
        <PopoverTitle className="sr-only">Issues</PopoverTitle>
        <ItemGroup>
          {issues.map((issue, index) => (
            <Item key={index} size="xs" render={<Link {...destination(issue.tab)} onClick={() => setOpen(false)} />}>
              <ItemMedia><span className={cn("size-2 rounded-full", DOTS[issue.tone])} /></ItemMedia>
              <ItemContent>
                <ItemTitle>{issue.label}</ItemTitle>
                {issue.detail ? <ItemDescription className="line-clamp-none font-mono break-all">{issue.detail}</ItemDescription> : null}
              </ItemContent>
              <ItemActions><ItemDescription>{SERVICE_PAGES.find((page) => page.id === issue.tab)?.label}</ItemDescription></ItemActions>
            </Item>
          ))}
        </ItemGroup>
      </PopoverContent>
    </Popover>
  );
}

/** A node's chip: anything about Deploys. A Deploy in flight, or what the next Deploy does. */
export function DeployChip({ chip }: { chip: DeployChipState | null }) {
  if (!chip) return null;
  if (chip.kind === "deploying") return <Badge variant="info">Deploying{chip.since === null ? null : <> <RunningTime from={new Date(chip.since * 1000)} /></>}</Badge>;
  if (chip.kind === "queued") return <Badge variant="secondary">Queued</Badge>;
  return <Badge variant={chip.variant}>{chip.label}</Badge>;
}

/** A tray's word for what the next Deploy creates or changes, sized to the tray. */
export function StagedBadge({ change }: { change: ReviewLifecycleKind }) {
  return <Badge variant="changed" className="h-4.5 shrink-0 px-1.5">{stagedWord(change)}</Badge>;
}
