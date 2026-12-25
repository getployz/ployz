import { Skeleton } from "#/components/ui/skeleton";

/** Stands in for the history while its code loads and until the first read of the Servers. */
export function HistoryPending() {
  return <div className="flex flex-col gap-3"><Skeleton className="h-24" /><Skeleton className="h-24" /></div>;
}
