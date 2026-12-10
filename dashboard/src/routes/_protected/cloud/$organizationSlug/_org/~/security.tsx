import { createFileRoute } from "@tanstack/react-router";
import { Schema } from "effect";
import { DashboardPage } from "#/components/dashboard-page";
import { prefetchRemote, streamRemote } from "#/collections/route-data";
import { requireOrganization } from "#/modules/organization/organization.route-data";
import { SECURITY_FROM } from "#/modules/passkeys/passkey-trouble";
import { passkeysQueryOptions } from "#/modules/passkeys/passkeys.queries";
import { ConnectedAgentsSection, securityReads, SessionsSection } from "../-components/account-sections";
import { PasskeysSection } from "../-components/passkeys-section";
import { TrustAsksSection } from "../-components/trust-asks-section";

export const Route = createFileRoute("/_protected/cloud/$organizationSlug/_org/~/security")({
  staticData: { section: "security" },
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({ from: Schema.optional(Schema.Literals(SECURITY_FROM)) })),
  loader: async ({ context, params }) => {
    const scope = { queryClient: context.queryClient, sessionId: context.session.session.id, userId: context.session.user.id };
    const reads = prefetchRemote(scope, ...securityReads(scope));
    const { access } = await requireOrganization(context, params.organizationSlug);
    if (access === "member") streamRemote(context, passkeysQueryOptions(params.organizationSlug));
    return reads;
  },
  component: SecurityPage,
});

function SecurityPage() {
  const { from } = Route.useSearch();
  const { organizationSlug } = Route.useParams();
  return (
    <DashboardPage width="content" title="Security">
      <div className="flex flex-col gap-6">
        <TrustAsksSection organizationSlug={organizationSlug} />
        <PasskeysSection from={from} />
        <SessionsSection />
        <ConnectedAgentsSection />
      </div>
    </DashboardPage>
  );
}
