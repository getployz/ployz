/** @data-source remote: what a proposed Deploy would sign, planned as it is now, read again after a minute */
import { type QueryClient, queryOptions } from "@tanstack/react-query";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { prepareDeployTapServerFn } from "./deploy-tap.functions";
import { pickedAt, prepareDeploy } from "./deploy-tap";
import { ownerLookup } from "./source-step";

export function proposalChangesOptions(queryClient: QueryClient, organizationSlug: string, id: string, command: AdmitDeploy) {
  return queryOptions({
    queryKey: ["proposal-changes", organizationSlug, id, command.version ?? null],
    staleTime: 60_000,
    queryFn: async () => {
      const planned = await prepareDeployTapServerFn({
        data: { organizationSlug, environment: command.environment, services: [...command.services ?? []], rule: true, ...pickedAt(command) },
      });
      const prepared = await prepareDeploy(command, async () => planned, ownerLookup(queryClient, organizationSlug));
      if (prepared.kind !== "ask" && prepared.kind !== "admit") return null;
      const draft = prepared.kind === "ask" ? prepared.ask.draft : null;
      const picks = planned.kind === "plan" ? planned.plan.picks ?? [] : [];
      if (draft === null && picks.length === 0) return null;
      return { draft, names: prepared.kind === "ask" ? prepared.ask.names : new Map<string, string>(), picks };
    },
  });
}
