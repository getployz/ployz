import { Cause, Effect, Stream } from "effect";
import { currentChangeCursor } from "#/collections/change-log/change-log.server";
import { OrganizationChanges } from "#/collections/change-log/org-changes.server";
import { collectionsOf } from "#/collections/change-sources";
import { authorizeRequest } from "#/modules/organization/access.server";
import { eventStreamResponse, sseEvent } from "#/server/event-stream";
import { isClientDisconnect } from "#/server/public-error";

const noChanges = (cause: Cause.Cause<unknown>) =>
  (isClientDisconnect(cause) ? Effect.logDebug : Effect.logError)("Organization change log read failed.", cause).pipe(Effect.as(null));

/**
 * Organization change stream: it first names the Organization the slug resolved to, then each event names the
 * collections to refetch. It never resumes: every connect starts at the current horizon, and the client's refetch on
 * `open` covers the gap. It ends when the Organization is gone, so the client reconnects and learns what the slug names now.
 */
export const handleOrgChangesRequest = Effect.fn("OrgChanges.stream")(function* (request: Request, organizationSlug: string) {
  const { organization } = yield* authorizeRequest(request.headers, organizationSlug, "org:read");
  // Taken before the response opens: the client refetches on `open`, so every change at or after
  // this cursor is either in that refetch or announced by the stream.
  const cursor = yield* currentChangeCursor().pipe(Effect.catchCause(noChanges));
  const { watch } = yield* OrganizationChanges;
  // EventSource never reconnects after a non-200 response, so a failed read still opens the stream,
  // sends `retry:`, and ends at once: the client reconnects and tries again.
  const events = cursor === null ? Stream.empty : Stream.make(sseEvent({ event: "organization", data: { id: organization.id } })).pipe(
    Stream.concat(watch({ organizationId: organization.id, since: cursor }).pipe(
      Stream.map(collectionsOf),
      // A source table may feed no collection.
      Stream.filter((collections) => collections.length > 0),
      Stream.map((collections) => sseEvent({ event: "changes", data: { collections } })),
    )),
  );
  return eventStreamResponse(request.signal, () => Stream.toAsyncIterable(events), { heartbeatMs: 15_000, retryMs: 1000 });
});
