import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useHydrated } from "@tanstack/react-router";
import { PackageIcon } from "lucide-react";
import { ConfirmDialog } from "#/components/confirm-dialog";
import { SettingsEmpty, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsAddButton, SettingsFoot, SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { useFleet, useLiveCluster } from "#/modules/live-cluster/live-cluster-provider";
import { useMemberGate } from "#/modules/organization/members.queries";
import { ProblemAlert } from "#/modules/passkeys/passkey-problem";
import { AddLoginDialog } from "#/modules/registry-logins/add-login-dialog";
import { registryLoginsQuery, useRemoveLogin } from "#/modules/registry-logins/registry-logins.queries";

/** The list streams in after the page's HTML, so the first browser render has to match the server's, which had no list. */
export function RegistryLoginsSettings({ organizationSlug }: { organizationSlug: string }) {
  const logins = useQuery(registryLoginsQuery(organizationSlug));
  const operate = useMemberGate(organizationSlug, "servers:operate").allowed;
  const remove = useRemoveLogin(organizationSlug);
  const [removing, setRemoving] = useState<string | null>(null);
  const hydrated = useHydrated();
  const hosts = hydrated ? logins.data : undefined;
  return <SettingsSection id="registry-logins" title="Registry logins">
    {hosts === undefined ? <SettingsEmpty title={hydrated && logins.isError ? logins.error.message : "Loading…"} /> : null}
    {hosts?.length === 0 && !operate ? <SettingsEmpty title="No logins yet" /> : null}
    {hosts?.map((host) => <SettingsListItem key={host} media={<PackageIcon />} label={<span className="font-mono">{host}</span>} commit="none"
      actions={operate ? <Button variant="outline" size="sm" aria-label={`Remove ${host}`} onClick={() => setRemoving(host)}>Remove</Button> : undefined} />)}
    {hosts !== undefined && operate ? <AddLogin organizationSlug={organizationSlug} /> : null}
    <ConfirmDialog open={removing !== null} onOpenChange={(open) => { if (!open) setRemoving(null); }}
      title={`Remove the login for ${removing ?? ""}?`} description="Your servers will stop pulling private images from it."
      actionLabel="Remove" variant="destructive" onConfirm={() => {
        if (removing !== null) remove.mutate(removing);
        setRemoving(null);
      }} />
  </SettingsSection>;
}

/** The form seals to the key the Servers prove to this browser, so it opens once the visit is connected. */
function AddLogin({ organizationSlug }: { organizationSlug: string }) {
  const { state, connect } = useLiveCluster();
  const fleet = useFleet();
  const [adding, setAdding] = useState(false);
  return <SettingsFoot>
    <SettingsAddButton disabled={state.kind === "approving"} onClick={() => {
      setAdding(true);
      if (fleet === null) connect();
    }}>Add login</SettingsAddButton>
    {adding && state.kind === "failed" ? <ProblemAlert problem={state.problem} organizationSlug={organizationSlug} from="server" /> : null}
    {adding && state.kind === "no_servers" ? <p className="text-sm text-muted-foreground">No servers yet</p> : null}
    {adding && fleet !== null ? <AddLoginDialog organizationSlug={organizationSlug} fleet={fleet} onClose={() => setAdding(false)} /> : null}
  </SettingsFoot>;
}
