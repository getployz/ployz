import { Button } from "#/components/ui/button";
import { Skeleton } from "#/components/ui/skeleton";

/** Skeleton rows sized to match `Item size="sm"` list rows (66px tall, gap-1) for zero layout shift. */
export function ListRowSkeletons({ count = 3 }: { count?: number }) {
  return (
    <div aria-hidden className="flex flex-col gap-1">
      {Array.from({ length: count }, (_, row) => (
        <div key={row} className="flex w-full items-center justify-between gap-2.5 rounded-lg border border-transparent px-3 py-2.5">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <Skeleton className="h-5 w-48 max-w-full" />
            <Skeleton className="h-5 w-32 max-w-full" />
          </div>
          <Skeleton className="h-4 w-16 shrink-0" />
        </div>
      ))}
    </div>
  );
}

/** The end of a paged list: Show more while another page exists, skeleton rows while it loads. */
export function ShowMore({ hasMore, loading, onShowMore }: { hasMore: boolean; loading: boolean; onShowMore: () => void }) {
  if (loading) return <ListRowSkeletons />;
  return hasMore ? <Button size="sm" variant="ghost" className="self-start" onClick={onShowMore}>Show more</Button> : null;
}
