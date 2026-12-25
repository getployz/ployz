import { Skeleton } from "#/components/ui/skeleton";

/** Stands in for the canvas while its code loads and until the first read of the Servers. */
export function CanvasPending() {
  return <div className="flex h-full items-center justify-center"><Skeleton className="h-24 w-64" /></div>;
}
