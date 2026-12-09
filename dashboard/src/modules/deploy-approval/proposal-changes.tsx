import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { AdmitDeploy } from "#/modules/config-store/admit-deploy";
import { ChangeList } from "./change-summary";
import { proposalChangesOptions } from "./proposal-changes.queries";

/** What a proposed Deploy changes, as its approval page signs it. */
export function ProposalChanges({ organizationSlug, id, command }: { organizationSlug: string; id: string; command: AdmitDeploy }) {
  const { data } = useQuery(proposalChangesOptions(useQueryClient(), organizationSlug, id, command));
  if (data === undefined || data === null || data.draft === null) return null;
  return <ChangeList draft={data.draft} names={data.names} />;
}
