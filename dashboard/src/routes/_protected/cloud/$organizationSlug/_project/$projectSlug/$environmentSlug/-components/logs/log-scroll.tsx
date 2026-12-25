import { ArrowDownIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";
import { Empty, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { useTimeZone, zoneLabel } from "#/utils/time-zone";
import { cn } from "#/lib/utils";
import { useLayoutEffect, useRef, type ReactNode } from "react";
import { observeElementRect, useVirtualizer, type VirtualizerOptions } from "@tanstack/react-virtual";

const FOLLOW_WITHIN_PX = 48;

export function useLogScroll(options: Pick<VirtualizerOptions<HTMLDivElement, HTMLDivElement>, "count" | "getItemKey" | "onChange">) {
  const element = useRef<HTMLDivElement>(null);
  const view = element.current;
  // The virtualizer's isAtEnd lags its last scroll by a frame, and its followOnAppend misses lines landing above the last.
  const wasAtEnd = !view || view.scrollHeight - view.clientHeight - view.scrollTop <= FOLLOW_WITHIN_PX;
  const virtual = useVirtualizer({
    ...options,
    getScrollElement: () => element.current,
    estimateSize: () => 24,
    overscan: 12,
    anchorTo: "end",
    followOnAppend: true,
    scrollEndThreshold: FOLLOW_WITHIN_PX,
    // A view that shrinks while it shows the newest line keeps showing it: the DOM already has the new size here, so
    // this reads the size it had, and moves to the end before the virtualizer's readers see it scrolled up.
    observeElementRect: (instance, cb) => observeElementRect(instance, (rect) => {
      const was = instance.scrollRect, view = instance.scrollElement;
      if (view && was && rect.height < was.height && instance.getTotalSize() - was.height - (instance.scrollOffset ?? 0) <= instance.options.scrollEndThreshold) {
        view.scrollTop = view.scrollHeight;
        instance.scrollOffset = view.scrollTop;
      }
      cb(rect);
    }),
  });
  useLayoutEffect(() => {
    if (wasAtEnd) virtual.scrollToEnd();
  }, [virtual, wasAtEnd, options.count]);
  return { element, virtual };
}

/** Log columns' widths, shared by the header, the rows, and their skeleton. */
export const LOG_TIME_COLUMN = { container: "w-48" } as const;

/** The column header a log reads under; the time column names its zone. */
export function LogHeader({ time, children }: { time: string; children: ReactNode }) {
  const zone = zoneLabel(useTimeZone());
  return <div className="flex h-8 shrink-0 items-center gap-3 border-b px-1 font-mono text-xs text-muted-foreground">
    <span className={cn("shrink-0", time)}>Time ({zone})</span>
    {/* A phone stacks each time over its line, so only the time's heading shows. */}
    <span className="min-w-0 flex-1 max-sm:hidden">{children}</span>
  </div>;
}

/** Floats over the bottom of a log the reader has scrolled up in, and jumps back to the newest line. */
export function LatestButton({ onClick }: { onClick: () => void }) {
  return <Button variant="outline" size="sm" onClick={onClick}
    className="absolute bottom-3 left-1/2 -translate-x-1/2 shadow-sm animate-in fade-in slide-in-from-bottom-2">
    Latest<ArrowDownIcon data-icon="inline-end" />
  </Button>;
}

/** A log with nothing to show: said once, in the middle of where the lines would be. */
export function LogEmpty({ title, children }: { title: string; children?: ReactNode }) {
  return <Empty>
    <EmptyHeader>
      <EmptyTitle>{title}</EmptyTitle>
      {children ? <EmptyDescription>{children}</EmptyDescription> : null}
    </EmptyHeader>
  </Empty>;
}

const LINE_WIDTHS = ["w-2/5", "w-3/5", "w-1/3", "w-1/2"];

/** Log lines' shape (a time, then the message), held until the lines arrive. */
export function LogSkeleton({ rows = LINE_WIDTHS.length, label, time }: { rows?: number; label: string; time: string }) {
  return <ol aria-busy aria-label={label}>
    {LINE_WIDTHS.slice(0, rows).map((width) => <li key={width} className="flex h-6 items-center gap-3 px-1">
      <Skeleton className={cn("h-3 shrink-0", time)} />
      <Skeleton className={cn("h-3", width)} />
    </li>)}
  </ol>;
}
