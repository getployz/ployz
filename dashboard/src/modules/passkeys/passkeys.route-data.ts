import { carriedIntent, intentOf, type IntentSearch } from "#/modules/onboarding/intent";
import { redirect } from "@tanstack/react-router";
import type { RouteDataContext } from "#/collections/route-data";
import { ownPasskeysQueryOptions } from "./passkeys.queries";

/** Where someone with a passkey goes: their Organization, carrying what they came to deploy. */
export const onward = (intent: IntentSearch) =>
  intentOf(intent).kind === "none" ? { to: "/cloud", replace: true } as const : { to: "/new", search: carriedIntent(intent), replace: true } as const;

/** The passkey page is for someone without one: anyone who has one goes on. */
export async function requireNoPasskey(context: RouteDataContext, intent: IntentSearch) {
  const passkeys = await context.queryClient.ensureQueryData(ownPasskeysQueryOptions());
  if (passkeys.length > 0) throw redirect(onward(intent));
}
