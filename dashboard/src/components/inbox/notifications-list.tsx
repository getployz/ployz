import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { RelativeTime } from "#/components/relative-time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { cn } from "#/lib/utils";
import {
  type InboxNotificationItem,
  type NotificationScope,
  type NotificationSeverity,
  notificationTargetHref,
} from "#/modules/notifications/notification-types";
import {
  inboxNotificationsOptions,
  useManualResolveNotification,
  useMarkAllNotificationsRead,
  useMarkNotificationRead,
} from "#/modules/notifications/notifications.queries";

const SEVERITY_DOT = {
  destructive: "bg-destructive",
  warning: "bg-warning",
  info: "bg-info",
} satisfies Record<NotificationSeverity, string>;

/** The Inbox's Notifications tab: what is going wrong now, then what recently stopped. */
export function NotificationsList({ organizationSlug, onNavigate }: { organizationSlug: string; onNavigate: () => void }) {
  const [scope, setScope] = useState<NotificationScope>("organization");
  const feed = useQuery(inboxNotificationsOptions(scope, organizationSlug)).data;
  const markAll = useMarkAllNotificationsRead();
  const active = feed?.active ?? [];
  const resolved = feed?.resolved ?? [];
  const unread = feed?.unreadActiveCount ?? 0;
  const showOrg = scope === "all";
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <ToggleGroup variant="outline" size="sm" spacing={0} value={[scope]} aria-label="Show notifications from"
          onValueChange={([next]) => { if (next === "organization" || next === "all") setScope(next); }}>
          <ToggleGroupItem value="organization">Organization</ToggleGroupItem>
          <ToggleGroupItem value="all">All</ToggleGroupItem>
        </ToggleGroup>
        <Button variant="ghost" size="sm" disabled={unread === 0}
          onClick={() => markAll.mutate(scope === "organization" ? { scope, organizationSlug } : { scope })}>
          Mark all read
        </Button>
      </div>
      {active.length === 0 && resolved.length === 0 ? (
        <Empty>
          <EmptyHeader>
            <EmptyTitle>No notifications</EmptyTitle>
            <EmptyDescription>Alerts for downtime, failed deploys, upgrades, and crashes show up here.</EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : (
        <>
          <NotificationSection id="active" title="Active" items={active} showOrg={showOrg} onNavigate={onNavigate} />
          <NotificationSection id="resolved" title="Resolved" items={resolved} showOrg={showOrg} onNavigate={onNavigate} />
        </>
      )}
    </div>
  );
}

function NotificationSection({ id, title, items, showOrg, onNavigate }: {
  id: string;
  title: string;
  items: readonly InboxNotificationItem[];
  showOrg: boolean;
  onNavigate: () => void;
}) {
  if (items.length === 0) return null;
  return (
    <section aria-labelledby={`inbox-${id}-heading`} className="flex flex-col gap-2">
      <h2 id={`inbox-${id}-heading`} className="text-sm font-semibold">{title}</h2>
      <ul className="flex flex-col divide-y rounded-lg border">
        {items.map((item) => <NotificationRow key={item.id} item={item} showOrg={showOrg} onNavigate={onNavigate} />)}
      </ul>
    </section>
  );
}

function NotificationRow({ item, showOrg, onNavigate }: { item: InboxNotificationItem; showOrg: boolean; onNavigate: () => void }) {
  const navigate = useNavigate();
  const markRead = useMarkNotificationRead();
  const resolve = useManualResolveNotification();
  const isActive = item.status === "active";
  const unread = isActive && !item.isRead;
  const open = () => {
    if (!item.isRead) markRead.mutate(item.id);
    if (item.target === null) return;
    onNavigate();
    void navigate({ href: notificationTargetHref(item.target) });
  };
  return (
    <li data-unread={unread || undefined} className="flex items-start gap-2 p-3">
      <button type="button" onClick={open} className="flex min-w-0 flex-1 items-start gap-2 text-left">
        <span aria-hidden className={cn("mt-1.5 size-2 shrink-0 rounded-full", isActive ? SEVERITY_DOT[item.severity] : "bg-muted-foreground/40")} />
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex items-center gap-2">
            <span className={cn("truncate text-sm", unread ? "font-semibold" : "font-normal")}>{item.title}</span>
            {item.count > 1 && <Badge variant="secondary">{item.count}×</Badge>}
            {unread && <span className="sr-only">Unread</span>}
          </span>
          <span className="line-clamp-2 text-xs text-muted-foreground">{item.body}</span>
          <span className="flex flex-wrap gap-x-2 text-xs text-muted-foreground">
            {showOrg && <span>{item.organizationName}</span>}
            <RelativeTime date={new Date(item.updatedAt)} />
            {!isActive && <span>{item.resolvedByName ? `Resolved by ${item.resolvedByName}` : "Resolved"}</span>}
          </span>
        </span>
      </button>
      {isActive && (
        <Button variant="outline" size="sm" onClick={() => resolve.mutate(item.id)}>
          Resolve
        </Button>
      )}
    </li>
  );
}
