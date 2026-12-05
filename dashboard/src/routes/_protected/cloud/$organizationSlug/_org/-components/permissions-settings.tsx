import { useSuspenseQuery } from "@tanstack/react-query";
import { SettingsSection } from "#/components/settings/settings-section";
import { refusalFor } from "#/modules/organization/permissions";
import { useRoleGate } from "#/modules/organization/members.queries";
import { ASK_CHOICES, ASK_LABELS, AskOrAllowRow } from "#/modules/policy/ask-or-allow";
import { organizationAsksQueryOptions, useSetOrganizationAsks } from "#/modules/policy/asks.queries";
import type { OrganizationAsks } from "#/modules/policy/decide";

export function PermissionsSettings({ organizationSlug }: { organizationSlug: string }) {
  const { data: saved } = useSuspenseQuery(organizationAsksQueryOptions(organizationSlug));
  const set = useSetOrganizationAsks(organizationSlug);
  const gate = useRoleGate(organizationSlug, "environments:approvals", refusalFor("environments:approvals", "change this"));
  const shown: OrganizationAsks = set.isPending ? { ...saved, ...set.variables } : saved;
  const row = (key: keyof OrganizationAsks, id: string, label: string, hint: string) => (
    <AskOrAllowRow id={id} label={label} hint={hint} value={shown[key]} choices={ASK_CHOICES} labels={ASK_LABELS} gate={gate}
      onChange={(next) => set.mutate({ [key]: next })} />
  );
  return (
    <SettingsSection id="permissions" title="Approvals" description="For agents. Each environment follows these unless it sets its own.">
      {row("agentDeploys", "agent-deploys", "Agent deploys", "Any deploy an agent starts.")}
      {row("destructiveDeploys", "destructive-deploys", "Destructive deploys", "An agent's deploy or action that deletes a service or data.")}
      {row("serverRemovals", "server-removals", "Server removals", "An agent removing or forgetting a server.")}
    </SettingsSection>
  );
}
