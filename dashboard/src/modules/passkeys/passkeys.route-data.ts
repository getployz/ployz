import { redirect } from "@tanstack/react-router";
import type { RouteDataContext } from "#/collections/route-data";
import { ownPasskeysQueryOptions } from "./passkeys.queries";

/** The passkey page is for someone without one: anyone who has one goes on to their Organization. */
export async function requireNoPasskey(context: RouteDataContext) {
  const passkeys = await context.queryClient.ensureQueryData(ownPasskeysQueryOptions());
  if (passkeys.length > 0) throw redirect({ to: "/cloud", replace: true });
}
