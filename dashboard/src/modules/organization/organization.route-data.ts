import { notFound, redirect } from "@tanstack/react-router";
import { prefetchOrgStore, type RouteDataContext } from "#/collections/route-data";
import { carriedIntent, type IntentSearch } from "#/modules/onboarding/intent";
import { organizationStateQueryOptions } from "./organization-state.queries";

export async function requireOrganization(context: RouteDataContext, organizationSlug: string) {
  const { activeOrganization, formerOrganization, hasPasskey } = await context.queryClient.ensureQueryData(organizationStateQueryOptions(organizationSlug));
  if (activeOrganization?.slug !== organizationSlug) throw notFound(formerOrganization === null ? undefined : { data: { formerOrganization } });
  return { ...activeOrganization, hasPasskey };
}

/**
 * Starts Org Store readiness in parallel with the Organization gate, then enforces passkey/onboarding
 * redirects before awaiting the Org Store (suppressing background errors if a redirect is thrown).
 */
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
 * Organization, carrying what they came to deploy. Support staff look in without one.
 */
export function requirePasskey(organization: { readonly access: "member" | "support"; readonly hasPasskey: boolean }, intent: IntentSearch) {
  if (organization.access === "member" && !organization.hasPasskey) throw redirect({ to: "/cloud/passkey", search: carriedIntent(intent), replace: true });
}

/** The first segments under an Organization that aren't a Project's name. */
const ORGANIZATION_PAGES = new Set(["", "~", "new", "welcome", "approve"]);

/**
 * What an Organization that hasn't finished onboarding may open: the welcome page, an approval link, and its Projects'
 * pages, where the ready card stands over the canvas. Everything else, including any page added later, opens welcome.
 */
export function opensWhileOnboarding(organizationSlug: string, pathname: string) {
  const base = `/cloud/${organizationSlug}/`;
  if (!pathname.startsWith(base)) return false;
  const [first = "", ...rest] = pathname.slice(base.length).split("/");
  if (first === "welcome") return rest.every((segment) => segment === "");
  if (first === "approve") return rest.length > 0;
  return !ORGANIZATION_PAGES.has(first);
}

/**
 * Onboarding is a gate: a member of an Organization that hasn't finished it lands on the welcome page from every page
 * but the few it allows, carrying what they came to deploy, and leaves welcome once it has. Support staff look in
 * without it.
 */
export function requireOnboarding(
  organization: { readonly slug: string; readonly access: "member" | "support"; readonly setupCompleted: boolean },
  pathname: string,
  intent: IntentSearch,
) {
  if (organization.access !== "member") return;
  const params = { organizationSlug: organization.slug };
  if (!organization.setupCompleted && !opensWhileOnboarding(organization.slug, pathname)) {
    throw redirect({ to: "/cloud/$organizationSlug/welcome", params, search: carriedIntent(intent), replace: true });
  }
  const welcome = `/cloud/${organization.slug}/welcome`;
  if (organization.setupCompleted && (pathname === welcome || pathname === `${welcome}/`)) {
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
