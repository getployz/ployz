import { redirect } from "@tanstack/react-router";
import type { RouteDataContext } from "#/collections/route-data";
import { ownPasskeysQueryOptions } from "./passkeys.queries";

export const onward = (template: string | undefined) =>
  template === undefined ? { to: "/cloud", replace: true } as const : { to: "/new", search: { template }, replace: true } as const;

export async function requireNoPasskey(context: RouteDataContext, template: string | undefined) {
  const passkeys = await context.queryClient.ensureQueryData(ownPasskeysQueryOptions());
  if (passkeys.length > 0) throw redirect(onward(template));
}
