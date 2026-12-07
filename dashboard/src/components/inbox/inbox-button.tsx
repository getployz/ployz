import { lazy, Suspense, useState } from "react";
import { useLocation } from "@tanstack/react-router";
import { BellIcon } from "lucide-react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Empty, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { Sheet, SheetContent, SheetHeader, SheetTitle, SheetTrigger } from "#/components/ui/sheet";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { needsYouCount, useNeedsYou } from "./needs-you";

// The cards sign with the SDK, whose WASM shouldn't load with every page.
const loadList = () => import("./needs-you-list");
const NeedsYouList = lazy(loadList);

export function InboxButton({ organizationSlug }: { organizationSlug: string }) {
  const needs = useNeedsYou(organizationSlug);
  const count = needsYouCount(needs);
  const waiting = `${count} waiting on you`;
  const pathname = useLocation({ select: (location) => location.pathname });
  const [openOn, setOpenOn] = useState<string | null>(null);
  // A link inside, like a deploy's review page, leaves the page the Inbox opened on, and the Inbox closes.
  if (openOn !== null && openOn !== pathname) setOpenOn(null);
  return (
    <Sheet open={openOn !== null} onOpenChange={(open) => setOpenOn(open ? pathname : null)}>
      {/* Polling can add an approval while focus is elsewhere, and a changed button name isn't announced. */}
      <span role="status" className="sr-only">{count > 0 ? waiting : ""}</span>
      <SheetTrigger render={<Button variant="outline" size="sm" aria-label={count > 0 ? `Inbox, ${waiting}` : "Inbox"} onPointerEnter={() => void loadList()} />}>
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
              <Suspense fallback={null}>
                <NeedsYouList organizationSlug={organizationSlug} needs={needs} />
              </Suspense>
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
