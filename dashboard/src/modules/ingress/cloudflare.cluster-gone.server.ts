import "@tanstack/react-start/server-only";
import { eq } from "drizzle-orm";
import { Effect } from "effect";
import { organizationCloudflareIngress } from "#/modules/ingress/tables";
import { Database } from "#/server/database.server";

/**
 * The Organization's Cluster is gone, so its Cloudflare setup goes with it: the next Cluster starts as one that never set
 * Cloudflare up. The tunnel and wildcard record stay the user's to delete in Cloudflare. Called in the transaction that
 * deletes the pairing.
 */
export const endClusterIngress = Effect.fn("Cloudflare.endClusterIngress")(function* (organizationId: string) {
  const { drizzle } = yield* Database;
  yield* drizzle.delete(organizationCloudflareIngress).where(eq(organizationCloudflareIngress.organizationId, organizationId));
});
