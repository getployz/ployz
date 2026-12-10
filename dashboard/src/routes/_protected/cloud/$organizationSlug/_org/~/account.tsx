import { createFileRoute, Link } from "@tanstack/react-router";
import { ShieldCheckIcon } from "lucide-react";
import { DashboardPage } from "#/components/dashboard-page";
import { prefetchRemote } from "#/collections/route-data";
import { SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsSection } from "#/components/settings/settings-section";
import { Button } from "#/components/ui/button";
import { requireOrganization } from "#/modules/organization/organization.route-data";
import { accountReads, AccountSections } from "../-components/account-sections";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/account")({
  staticData: { section: "account" },
  loader: async ({ context, params }) => {
    const scope = { queryClient: context.queryClient, sessionId: context.session.session.id, userId: context.session.user.id };
    const reads = prefetchRemote(scope, ...accountReads(scope));
    await requireOrganization(context, params.organizationSlug);
    return reads;
  },
  component: AccountPage,
});

/** The signed-in user's own settings, the same in every Organization they belong to: one page, no sections in the rail. */
function AccountPage() {
  const { organizationSlug } = Route.useParams();
  return (
    <DashboardPage width="content" title="Account">
      <div className="flex flex-col gap-6">
        <AccountSections />
        <SettingsSection id="security" title="Security">
          <SettingsList label="Security">
            <SettingsListItem
              media={<ShieldCheckIcon />}
              label="Passkeys, devices and sessions"
              hint="See which servers trust each one."
              commit="none"
              actions={(
                <Button variant="outline" size="sm" nativeButton={false}
                  render={<Link to="/cloud/$organizationSlug/~/security" params={{ organizationSlug }} />}>
                  Open Security
                </Button>
              )}
            />
          </SettingsList>
        </SettingsSection>
      </div>
    </DashboardPage>
  );
}
