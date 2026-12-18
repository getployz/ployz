/** @data-source remote: agents' Deploys waiting on a person, polled: an agent can ask, and a deploy or discard anywhere settles one, at any moment */
import { queryOptions } from "@tanstack/react-query";
import { askDestinationServerFn, environmentAsksServerFn, listWaitingAsksServerFn } from "#/modules/deploy-asks/deploy-asks.functions";

const POLL_MS = 5_000;

export type WaitingAskView = Awaited<ReturnType<typeof listWaitingAsksServerFn>>[number];

export function waitingAsksOptions(organizationSlug: string) {
  return queryOptions({
    queryKey: ["deploy-asks", organizationSlug],
    queryFn: () => listWaitingAsksServerFn({ data: { organizationSlug } }),
    staleTime: 0,
    refetchInterval: POLL_MS,
  });
}

export function environmentAsksOptions(organizationSlug: string, environmentId: string) {
  return queryOptions({
    queryKey: ["deploy-asks", organizationSlug, environmentId],
    queryFn: () => environmentAsksServerFn({ data: { organizationSlug, environmentId } }),
    staleTime: 0,
    refetchInterval: POLL_MS,
  });
}

export function askDestinationOptions(organizationSlug: string, id: string) {
  return queryOptions({
    queryKey: ["deploy-asks", organizationSlug, "destination", id],
    queryFn: () => askDestinationServerFn({ data: { organizationSlug, id } }),
    staleTime: 0,
  });
}
