import { useEffect, useState } from "react";
import { useLocation, useNavigate, useSearch } from "@tanstack/react-router";
import { BellIcon } from "lucide-react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Empty, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { Sheet, SheetContent, SheetHeader, SheetTitle, SheetTrigger } from "#/components/ui/sheet";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { needsYouCount, useNeedsYou } from "./needs-you";

// The cards sign with the SDK, whose WASM shouldn't load with every page.
const loadList = () => import("./needs-you-list").then((module) => module.default);
type List = Awaited<ReturnType<typeof loadList>>;

export function InboxButton({ organizationSlug }: { organizationSlug: string }) {
  const needs = useNeedsYou(organizationSlug);
  const count = needsYouCount(needs);
  const waiting = `${count} waiting on you`;
  const pathname = useLocation({ select: (location) => location.pathname });
  const [openOn, setOpenOn] = useState<string | null>(null);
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
  if (openOn !== null && openOn !== pathname) setOpenOn(null);
  const onOpenChange = (open: boolean) => {
    if (open) load();
    setOpenOn(open ? pathname : null);
    if (!open && linked) void navigate({ to: ".", search: ({ inbox: _, ...rest }) => rest, replace: true });
  };
  return (
    <Sheet open={linked || openOn !== null} onOpenChange={onOpenChange}>
      {/* Polling can add an approval while focus is elsewhere, and a changed button name isn't announced. */}
      <span role="status" className="sr-only">{count > 0 ? waiting : ""}</span>
      <SheetTrigger render={<Button variant="outline" size="sm" aria-label={count > 0 ? `Inbox, ${waiting}` : "Inbox"} onPointerEnter={load} />}>
        <BellIcon data-icon="inline-start" aria-hidden />
        <span className="max-wf-nav:hidden">Inbox</span>
        {count > 0 && <Badge variant="warning">{count}</Badge>}
      </SheetTrigger>
      <SheetContent side="right" className="gap-0">
        <SheetHeader>
          <SheetTitle>Inbox</SheetTitle>
        </SheetHeader>
        <div className="flex min-h-0 flex-1 flex-col px-4 pb-4">
          <Tabs defaultValue="needs-you" className="min-h-0 flex-1">
            <TabsList className="w-full">
              <TabsTrigger value="needs-you">Needs you{count > 0 && <Badge variant="warning">{count}</Badge>}</TabsTrigger>
              <TabsTrigger value="notifications">Notifications</TabsTrigger>
            </TabsList>
            <TabsContent value="needs-you" className="min-h-0 overflow-y-auto">
              {NeedsYouList && <NeedsYouList organizationSlug={organizationSlug} needs={needs} />}
            </TabsContent>
            <TabsContent value="notifications" className="min-h-0 overflow-y-auto">
              <Empty>
                <EmptyHeader>
                  <EmptyTitle>No notifications</EmptyTitle>
                </EmptyHeader>
              </Empty>
            </TabsContent>
          </Tabs>
        </div>
      </SheetContent>
    </Sheet>
  );
}
