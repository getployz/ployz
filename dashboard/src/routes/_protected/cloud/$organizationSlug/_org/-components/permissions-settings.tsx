import { useSuspenseQuery } from "@tanstack/react-query";
import { SettingsSection } from "#/components/settings/settings-section";
import { refusalFor } from "#/modules/organization/permissions";
import { useRoleGate } from "#/modules/organization/members.queries";
import { AskOrAllowRow } from "#/modules/policy/ask-or-allow";
import { serverRemovalsQueryOptions, useSetServerRemovals } from "#/modules/policy/asks.queries";

export function PermissionsSettings({ organizationSlug }: { organizationSlug: string }) {
  const { data: saved } = useSuspenseQuery(serverRemovalsQueryOptions(organizationSlug));
  const set = useSetServerRemovals(organizationSlug);
  const gate = useRoleGate(organizationSlug, "environments:approvals", refusalFor("environments:approvals", "change this"));
  return (
    <SettingsSection id="permissions" title="Approvals" description="For agents.">
      <AskOrAllowRow id="server-removals" label="Server removals" hint="An agent removing or forgetting a server."
        value={set.isPending ? set.variables : saved} gate={gate} onChange={(next) => set.mutate(next)} />
    </SettingsSection>
  );
}
