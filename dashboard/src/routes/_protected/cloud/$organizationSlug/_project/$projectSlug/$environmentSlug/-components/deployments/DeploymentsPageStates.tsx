import { RouteErrorAlert } from "#/components/route-error-alert";
import { Skeleton } from "#/components/ui/skeleton";

export function DeploymentsPagePending({ title = "Deployments" }: { title?: string }) {
  return (
    <div role="status" aria-label="Loading" className="flex flex-col gap-3 p-3">
      <h1 className="text-2xl font-semibold">{title}</h1>
      <Skeleton className="h-5 w-48 max-w-full" />
      <div className="flex flex-col gap-1">
        {Array.from({ length: 4 }, (_, index) => <Skeleton key={index} className="h-10 w-full" />)}
      </div>
    </div>
  );
}

export function DeploymentsPageError({ noun }: { noun: string }) {
  return (
    <div className="p-4">
      <RouteErrorAlert title={`${noun} couldn’t load`} description="Try loading the page again." />
    </div>
  );
}
