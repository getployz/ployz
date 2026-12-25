import { environmentManager } from "@tanstack/react-query";
import { redirect } from "@tanstack/react-router";

/**
 * The Namespace an Environment's URL names, and its ID. The SDK's WASM works both out, and it loads here, when an
 * Environment opens: a loader that imports it puts it in the client entry, and no page hydrates until it lands.
 * A failed import stays failed until the page reloads, so the browser then opens `href` from the server, which has both.
 */
export async function requireEnvironmentPlace({ projectSlug, environmentSlug }: { readonly projectSlug: string; readonly environmentSlug: string }, { href }: { readonly href: string }) {
  const { environmentId, namespaceForPlace } = await import("@ployz/sdk/config").catch((error) => {
    throw environmentManager.isServer() ? error : redirect({ href, reloadDocument: true });
  });
  const namespace = namespaceForPlace(projectSlug, environmentSlug);
  return { namespace, environmentId: environmentId(namespace) };
}
