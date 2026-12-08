/** @data-source remote: what a Drain of one Server would do with each Service its data holds there, read when the dialog opens */
import { defineChange } from "#/collections/change-log/declare";
import { latestAttemptQuery } from "./latest-attempt.queries";
import { queryOptions } from "@tanstack/react-query";
import { listLatestServerDrainsServerFn, previewServerDrainServerFn } from "./server-drain.functions";

/** Each Server's latest Drain. The Server page's loader prefetches it. */
export const serverDrains = latestAttemptQuery("server-drain", listLatestServerDrainsServerFn);

export const serverDrainPreview = (organizationSlug: string, machineId: string) => queryOptions({
  queryKey: [...serverDrains.keys.all, organizationSlug, "preview", machineId] as const,
  queryFn: () => previewServerDrainServerFn({ data: { organizationSlug, machineId } }),
  staleTime: 10_000,
});

export const serverDrainChange = defineChange({
  name: "server_drain",
  sources: ["server_drain_attempt"],
  invalidate: (_slug, scope) => void scope.queryClient.invalidateQueries({ queryKey: serverDrains.keys.all }),
});
