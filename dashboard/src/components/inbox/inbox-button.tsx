import { useQuery } from "@tanstack/react-query";
import { useLocation, useNavigate, useSearch } from "@tanstack/react-router";
import { BellIcon, SlidersHorizontalIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Sheet, SheetContent, SheetHeader, SheetTitle, SheetTrigger } from "#/components/ui/sheet";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { inboxNotificationsOptions } from "#/modules/notifications/notifications.queries";
import { needsYouCount, useNeedsYou } from "./needs-you";
import { NotificationsList } from "./notifications-list";
import { PreferencesView } from "./preferences-view";

// The cards sign with the SDK, whose WASM shouldn't load with every page.
const loadList = () => import("./needs-you-list").then((module) => module.default);
type List = Awaited<ReturnType<typeof loadList>>;

const plural = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

function inboxSummary(waiting: number, unread: number) {
  return [
    waiting > 0 ? `${waiting} waiting on you` : null,
    unread > 0 ? plural(unread, "unread notification", "unread notifications") : null,
  ].filter((part) => part !== null).join(", ");
}

export function InboxButton({ organizationSlug }: { organizationSlug: string }) {
  const needs = useNeedsYou(organizationSlug);
  const feed = useQuery(inboxNotificationsOptions("organization", organizationSlug)).data;
  const waiting = needsYouCount(needs);
  const unread = feed?.unreadActiveCount ?? 0;
  const total = waiting + unread;
  const summary = inboxSummary(waiting, unread);
  const tone = feed?.highestUnreadSeverity === "destructive" ? "destructive" : "warning";
  const pathname = useLocation({ select: (location) => location.pathname });
  const [openOn, setOpenOn] = useState<string | null>(null);
  const [showPreferences, setShowPreferences] = useState(false);
  // A failed download leaves this empty, so the next hover or open tries again.
  const [NeedsYouList, setNeedsYouList] = useState<List | null>(null);
  const load = () => void loadList().then((list) => setNeedsYouList(() => list), () => {});
  // An agent's approval link opens the Inbox with `inbox=needs-you`; any other page leaves the param behind.
  const linked = useSearch({ strict: false, select: (search) => search.inbox === "needs-you" });
  const navigate = useNavigate();
  useEffect(() => {
    if (linked) load();
  }, [linked]);
  // A link inside, like a deploy's review page, leaves the page the Inbox opened on, and the Inbox closes.
  if (openOn !== null && openOn !== pathname) {
    setOpenOn(null);
    if (showPreferences) setShowPreferences(false);
  }
  const onOpenChange = (open: boolean) => {
    if (open) load();
    setOpenOn(open ? pathname : null);
    if (!open) {
      setShowPreferences(false);
      if (linked) void navigate({ to: ".", search: ({ inbox: _, ...rest }) => rest, replace: true });
    }
  };
  return (
    <Sheet open={linked || openOn !== null} onOpenChange={onOpenChange}>
      {/* Polling can add an item while focus is elsewhere, and a changed button name isn't announced. */}
      <span role="status" className="sr-only">{summary}</span>
      <SheetTrigger render={<Button variant="outline" size="sm" className="relative" aria-label={summary ? `Inbox, ${summary}` : "Inbox"} onPointerEnter={load} />}>
        <BellIcon data-icon="inline-start" aria-hidden />
        <span className="max-wf-nav:hidden">Inbox</span>
        {total > 0 && <Badge variant={tone} className="pointer-events-none absolute -top-2 -right-2">{total}</Badge>}
      </SheetTrigger>
      <SheetContent side="right" className="gap-0">
        <SheetHeader className="flex-row items-center gap-2">
          <SheetTitle>Inbox</SheetTitle>
          <Button variant="ghost" size="icon-sm" aria-label="Notification preferences" aria-pressed={showPreferences}
            onClick={() => setShowPreferences((shown) => !shown)}>
            <SlidersHorizontalIcon />
          </Button>
        </SheetHeader>
        <div className="flex min-h-0 flex-1 flex-col overflow-y-auto px-4 pb-4">
          {showPreferences ? <PreferencesView onBack={() => setShowPreferences(false)} /> : (
            <Tabs defaultValue="needs-you" className="min-h-0 flex-1">
              <TabsList className="w-full">
                <TabsTrigger value="needs-you">Needs you{waiting > 0 && <Badge variant="warning">{waiting}</Badge>}</TabsTrigger>
                <TabsTrigger value="notifications">Notifications{unread > 0 && <Badge variant={tone}>{unread}</Badge>}</TabsTrigger>
              </TabsList>
              <TabsContent value="needs-you" className="min-h-0">
                {NeedsYouList && <NeedsYouList organizationSlug={organizationSlug} needs={needs} />}
              </TabsContent>
              <TabsContent value="notifications" className="min-h-0">
                <NotificationsList organizationSlug={organizationSlug} onNavigate={() => onOpenChange(false)} />
              </TabsContent>
            </Tabs>
          )}
        </div>
      </SheetContent>
    </Sheet>
  );
}
