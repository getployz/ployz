import { notFound, redirect } from "@tanstack/react-router";
import { prefetchOrgStore, type RouteDataContext } from "#/collections/route-data";
import { carriedIntent, type IntentSearch } from "#/modules/onboarding/intent";
import { organizationStateQueryOptions } from "./organization-state.queries";

export async function requireOrganization(context: RouteDataContext, organizationSlug: string) {
  const { activeOrganization, formerOrganization, hasPasskey } = await context.queryClient.ensureQueryData(organizationStateQueryOptions(organizationSlug));
  if (activeOrganization?.slug !== organizationSlug) throw notFound(formerOrganization === null ? undefined : { data: { formerOrganization } });
  return { ...activeOrganization, hasPasskey };
}

export async function requireOrganizationWithOrgStore(
  context: RouteDataContext,
  organizationSlug: string,
  pathname: string,
  intent: IntentSearch,
) {
  const orgStoreReady = prefetchOrgStore(context, organizationSlug);
  try {
    const organization = await requireOrganization(context, organizationSlug);
    requirePasskey(organization, intent);
    requireOnboarding(organization, pathname, intent);
    await orgStoreReady;
    return organization;
  } catch (error) {
    void orgStoreReady.catch(() => {});
    throw error;
  }
}

/**
 * A passkey comes before any Organization: a member without one lands on the passkey page from every page of every
 * Organization. Support staff look in without one.
 */
export function requirePasskey(organization: { readonly access: "member" | "support"; readonly hasPasskey: boolean }, intent: IntentSearch) {
  if (organization.access === "member" && !organization.hasPasskey) throw redirect({ to: "/cloud/passkey", search: carriedIntent(intent), replace: true });
}

const ORGANIZATION_PAGES = new Set(["", "~", "new", "welcome", "approve"]);

export function opensWhileOnboarding(organizationSlug: string, pathname: string) {
  const base = `/cloud/${organizationSlug}/`;
  if (!pathname.startsWith(base)) return false;
  const [first = "", ...rest] = pathname.slice(base.length).split("/");
  const below = rest.filter((segment) => segment !== "");
  if (first === "~") return below.length === 1 && below[0] === "settings";
  if (first === "approve") return below.length > 0;
  if (below.length > 0) return true;
  return first === "welcome" || !ORGANIZATION_PAGES.has(first);
}

export function requireOnboarding(
  organization: { readonly slug: string; readonly onboarding: boolean },
  pathname: string,
  intent: IntentSearch,
) {
  const params = { organizationSlug: organization.slug };
  if (organization.onboarding && !opensWhileOnboarding(organization.slug, pathname)) {
    throw redirect({ to: "/cloud/$organizationSlug/welcome", params, search: carriedIntent(intent), replace: true });
  }
  const welcome = `/cloud/${organization.slug}/welcome`;
  if (!organization.onboarding && (pathname === welcome || pathname === `${welcome}/`)) {
    throw redirect({ to: "/cloud/$organizationSlug/~", params, replace: true });
  }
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
