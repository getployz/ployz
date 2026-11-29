/** @data-source remote: the Organization's Activity, newest first, a page at a time; read when its page opens and on focus, never pushed */
import { infiniteQueryOptions, useSuspenseInfiniteQuery } from "@tanstack/react-query";
import { readActivityServerFn } from "./activity.functions";

const FIRST_PAGE: string | null = null;

export function activityOptions(organizationSlug: string) {
  return infiniteQueryOptions({
    queryKey: ["activity", organizationSlug] as const,
    staleTime: 30_000,
    initialPageParam: FIRST_PAGE,
    queryFn: async ({ pageParam }) => {
      const result = await readActivityServerFn({ data: { organizationSlug, before: pageParam } });
      if (!result.ok) throw new Error(result.refusal.message);
      return result.value;
    },
    getNextPageParam: (page) => page.next,
  });
}

export function useActivity(organizationSlug: string) {
  return useSuspenseInfiniteQuery(activityOptions(organizationSlug));
}
