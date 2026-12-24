import "@tanstack/react-start/server-only";
import { Effect } from "effect";
import { collectionsOf } from "#/collections/change-sources";
import { readChangeWindow } from "#/collections/change-log/change-log.server";

/**
 * What an Organization's change stream names next: the collections changed since `since`, and the cursor after them.
 * Null once the Organization is gone, so the stream ends and its client reconnects to whatever the slug names now.
 */
export const readOrganizationChanges = Effect.fn("OrgChanges.read")(function* (input: { organizationId: string; since: string }) {
  const window = yield* readChangeWindow({ ...input, checkOrganization: true });
  if (!window.organizationExists) return null;
  return { cursor: window.cursor, collections: collectionsOf(window.sourceTables) };
});
