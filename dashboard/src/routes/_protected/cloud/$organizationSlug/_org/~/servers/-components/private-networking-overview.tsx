import { useQuery } from "@tanstack/react-query";
import { ArrowLeftRightIcon, LockIcon, ServerIcon, ShieldCheckIcon } from "lucide-react";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { cn } from "#/lib/utils";
import type { ClusterScope } from "#/modules/cluster/cluster-scope";
import { privateAccessQueryOptions } from "#/modules/private-access/private-access.queries";

/** One quiet line: the servers on their encrypted mesh, Tailscale lit once a router serves, and that none of it is public. */
export function PrivateNetworkingOverview({ scope }: { scope: ClusterScope }) {
  const observed = useQuery(privateAccessQueryOptions(scope.organizationSlug)).data;
  const tailscale = observed?.servers.some(({ router }) => router === "running") ?? false;
  return (
    <div className="flex flex-wrap items-center gap-x-6 gap-y-2 text-sm text-muted-foreground">
      <div className="flex items-center gap-2">
        <ServerIcon aria-hidden className="size-4" />
        <span className="text-foreground">Your servers</span>
        <ArrowLeftRightIcon aria-hidden className="size-3.5" />
        <Tooltip>
          <TooltipTrigger render={<span className="flex items-center gap-2 underline decoration-dotted underline-offset-4" />}>
            <ShieldCheckIcon aria-hidden className="size-4" />
            <span className="text-foreground">WireGuard mesh</span>
          </TooltipTrigger>
          <TooltipContent>Every pair of servers talks over an encrypted tunnel.</TooltipContent>
        </Tooltip>
        <span aria-hidden>·</span>
        <span className={cn("flex items-center gap-1.5", tailscale ? "text-foreground" : "opacity-60")}>
          <span aria-hidden className={cn("size-1.5 rounded-full", tailscale ? "bg-success" : "bg-muted-foreground")} />
          Tailscale{tailscale ? null : " (optional)"}
        </span>
      </div>
      <div className="flex items-center gap-1.5">
        <LockIcon aria-hidden className="size-3.5" />
        Nothing here is public
      </div>
    </div>
  );
}
