/** @data-source remote: the Organization's draft_patch rows and visitor key, read from Postgres when the Drafts page or Agents settings open */
import { queryOptions } from "@tanstack/react-query";
import { draftsInboxServerFn, visitorKeyServerFn } from "./drafts.functions";

export const draftsInboxKey = (organizationSlug: string) => ["drafts-inbox", organizationSlug] as const;

export const draftsInbox = (organizationSlug: string) => queryOptions({
  queryKey: draftsInboxKey(organizationSlug),
  queryFn: () => draftsInboxServerFn({ data: { organizationSlug } }),
  staleTime: 10_000,
});

export const visitorKeyKey = (organizationSlug: string) => ["visitor-key", organizationSlug] as const;

export const visitorKey = (organizationSlug: string) => queryOptions({
  queryKey: visitorKeyKey(organizationSlug),
  queryFn: () => visitorKeyServerFn({ data: { organizationSlug } }),
  staleTime: 60_000,
});
