import { notFound, redirect } from "@tanstack/react-router";
import type { RouteDataContext } from "#/collections/route-data";
import { organizationStateQueryOptions } from "./organization-state.queries";

export async function requireOrganization(context: RouteDataContext, organizationSlug: string) {
  const { activeOrganization, formerOrganization, hasPasskey } = await context.queryClient.ensureQueryData(organizationStateQueryOptions(organizationSlug));
  if (activeOrganization?.slug !== organizationSlug) throw notFound(formerOrganization === null ? undefined : { data: { formerOrganization } });
  return { ...activeOrganization, hasPasskey };
}

/**
 * A passkey comes before any Organization: a member without one lands on the passkey page from every page of every
 * Organization. Support staff look in without one.
 */
export function requirePasskey(organization: { readonly access: "member" | "support"; readonly hasPasskey: boolean }) {
  if (organization.access === "member" && !organization.hasPasskey) throw redirect({ to: "/cloud/passkey", replace: true });
}

/**
 * Setup is a gate: a member lands on it from every page of an Organization that hasn't finished it, and leaves it once it
 * has. Support staff look in without it.
 */
export function requireSetup(organization: { readonly slug: string; readonly access: "member" | "support"; readonly setupCompleted: boolean }, pathname: string) {
  if (organization.access !== "member") return;
  const setup = `/cloud/${organization.slug}/~/setup`;
  const onSetup = pathname === setup || pathname.startsWith(`${setup}/`);
  const params = { organizationSlug: organization.slug };
  if (!organization.setupCompleted && !onSetup) throw redirect({ to: "/cloud/$organizationSlug/~/setup", params, replace: true });
  if (organization.setupCompleted && onSetup) throw redirect({ to: "/cloud/$organizationSlug/~", params, replace: true });
}

/** The Organization Account opens in: the one the user is acting in, else their first. Undefined when they are in none. */
export async function requireAccountOrganizationSlug(context: RouteDataContext, activeOrganizationSlug: string | null | undefined) {
  if (activeOrganizationSlug) return activeOrganizationSlug;
  const { organizations } = await context.queryClient.ensureQueryData(organizationStateQueryOptions());
  return organizations.find((organization) => organization.access === "member")?.slug;
}

/** Billing exists only on Ployz-hosted Cloud. */
export async function requireBilling(context: RouteDataContext, organizationSlug: string) {
  const organization = await context.queryClient.ensureQueryData(organizationStateQueryOptions(organizationSlug));
  if (!organization.billingEnabled) throw notFound();
}
