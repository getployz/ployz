import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { ChangeList } from "./change-summary";
import { prepareDeployTapServerFn } from "./deploy-tap.functions";
import { pickedAt, prepareDeploy } from "./deploy-tap";
import { ownerLookup } from "./source-step";

/** What a proposed Deploy changes, as its approval page signs it, once that plan reads the same. */
export function ProposalChanges({ organizationSlug, id, command }: { organizationSlug: string; id: string; command: AdmitDeploy }) {
  const queryClient = useQueryClient();
  const { data } = useQuery({
    queryKey: ["proposal-changes", organizationSlug, id, command.version ?? null],
    staleTime: 60_000,
    queryFn: async () => {
      const planned = await prepareDeployTapServerFn({
        data: { organizationSlug, environment: command.environment, services: [...command.services ?? []], rule: true, ...pickedAt(command) },
      });
      const prepared = await prepareDeploy(command, async () => planned, ownerLookup(queryClient, organizationSlug));
      return prepared.kind === "ask" && prepared.ask.draft !== null ? prepared.ask : null;
    },
  });
  if (data === undefined || data === null || data.draft === null) return null;
  return <ChangeList draft={data.draft} names={data.names} />;
}
