/** @data-source runtime: SSE log stream, older pages on scroll */
import { createCollection, localOnlyCollectionOptions } from "@tanstack/react-db";
import { Schema } from "effect";
import { cachedByCollectionScope, type CollectionScope } from "#/collections/scope";
import { liveStream } from "#/lib/live.stream";
import { appendContainerLogs, containerLogEventSchema, containerLogPageSchema, LIVE_LOG_LIMIT, mergeContainerHistory, restartContainerLogs, trimContainerLogs, type ContainerLogRow, type MissingReason, type MissingServer } from "./container-log.collection";
import { LOG_ROUTES } from "./log-routes";
import { getRuntimeRows } from "./runtime.collection";

export type ContainerLogSelection = { organizationSlug: string; projectSlug?: string; environmentSlug?: string; deploymentId?: string; serviceId?: string; serviceIdentity?: string };

/**
 * `opened`: the server has answered once, so an empty log means no output rather than not loaded yet.
 * `offline`: the organization's servers are unreachable, the one state the viewer can act on.
 * `refused`: the last connect got an error response; it keeps retrying until one opens.
 * `hidden`: the Organization hides its container logs from Ployz support; the stream closes and asks no more.
 * `missing`: Servers whose logs aren't here, by ID, with why; the live stream's and the last history page's.
 * `searching`: the text the stored history is being searched for. The live stream is closed while it is set.
 */
type LogStreamState = {
  opened: boolean; offline: boolean; refused: boolean; hidden: boolean;
  missing: { live: Record<string, { machineName: string; failed: Readonly<Record<string, MissingReason>> }>; history: readonly MissingServer[] };
  historyPending: boolean; historyError: boolean; searching: string;
};

const INITIAL: LogStreamState = { opened: false, offline: false, refused: false, hidden: false, missing: { live: {}, history: [] }, historyPending: false, historyError: false, searching: "" };
/** Fewer lines than this from the live tail, as an old Deployment's stopped containers give, reads Cloud's history at once. */
const SHORT_TAIL = 200;
/** Pages whose lines the live tail already had, read before giving the viewer older ones. */
const OVERLAP_PAGES = 4;
/** Scrollback stops growing here, until the viewer follows the newest lines again and the page trims it. */
const SCROLLBACK_LIMIT = LIVE_LOG_LIMIT * 3;

function createLogStream(id: string, selection: ContainerLogSelection, scope: CollectionScope) {
  let snapshot = INITIAL;
  const listeners = new Set<() => void>();
  const publish = (next: typeof snapshot) => { snapshot = next; listeners.forEach(listener => listener()); };
  // Cloud's history position: not read yet, a cursor, or null once it has nothing older.
  let cursor: string | null | undefined;
  const stored = new Set<string>();
  // Bumped by each reset, so a read begun before it lands nothing.
  let generation = 0;
  // One Service of the Environment whose older lines the Log Store reads, so a Service whose lines aren't loaded yet can be opened.
  let focused = "";
  const resetHistory = () => {
    cursor = undefined;
    stored.clear();
    generation++;
  };
  // Scrolled up, live lines wait so the ones being read stay put; past the limit the oldest waiting go.
  let following = true;
  // The next lines to land replace the log: waiting lines overflowed, or the stream closed while no viewer was on screen.
  let replace = false;
  let land = () => {};
  let controller = new AbortController();
  // A browser holds few connections to one host, so the stream is open only while a viewer is on screen.
  let viewers = 0;
  let closing: ReturnType<typeof setTimeout> | undefined;
  let link = { open: () => {}, close: () => {} };
  const query = new URLSearchParams(Object.entries(selection).filter((entry): entry is [string, string] => entry[1] !== undefined)).toString();
  const options = localOnlyCollectionOptions({ id, getKey: (row: ContainerLogRow) => row.id, initialData: [] });
  const collection = createCollection({
    ...options,
    startSync: false,
    gcTime: 300_000,
    sync: {
      sync(params) {
        const local = options.sync.sync(params);
        // Lines arrive one event each; land them in batches so a noisy service doesn't re-render the page per line.
        let pending: ContainerLogRow[] = [];
        let flush: ReturnType<typeof setTimeout> | undefined;
        land = () => {
          clearTimeout(flush);
          flush = undefined;
          if (!following) {
            // Servers' lines interleave out of order, so the ones kept are the newest by time, not the last to arrive.
            if (pending.length > LIVE_LOG_LIMIT) {
              pending = [...pending].sort((a, b) => (BigInt(a.timestamp) < BigInt(b.timestamp) ? -1 : BigInt(a.timestamp) > BigInt(b.timestamp) ? 1 : 0)).slice(-LIVE_LOG_LIMIT);
              replace = true;
            }
            return;
          }
          if (replace) {
            restartContainerLogs(collection, pending);
            resetHistory();
            replace = false;
          } else appendContainerLogs(collection, pending, stored);
          pending = [];
          // The oldest lines go first, so a trim takes the scrollback and history reads again from the new oldest.
          if (trimContainerLogs(collection) && cursor !== undefined) resetHistory();
        };
        // A replayed tail after a reconnect is dropped by the rows' ids. A refused stream ends its history reads.
        // A container that failed is sending again or has left; the note stays while another on that Server is still down.
        const recovered = (machineId: string, containerId: string) => {
          const server = snapshot.missing.live[machineId];
          if (!server || !(containerId in server.failed)) return;
          const { [machineId]: _, ...live } = snapshot.missing.live;
          const { [containerId]: __, ...failed } = server.failed;
          publish({ ...snapshot, missing: { ...snapshot.missing, live: Object.keys(failed).length ? { ...live, [machineId]: { ...server, failed } } : live } });
        };
        const runtime = getRuntimeRows(selection.organizationSlug, scope).collection;
        const open = () => liveStream(`${LOG_ROUTES.lines}?${query}`, {
          onOpen: () => { if (controller.signal.aborted) controller = new AbortController(); },
          // Any loss says so, so a first connection that fails never sits on the loading skeleton; only a refused one
          // also ends its history reads.
          onLost: (why) => {
            if (why === "refused") {
              controller.abort();
              publish({ ...snapshot, historyPending: false });
            }
            if (!snapshot.offline && !snapshot.refused) publish({ ...snapshot, refused: true });
          },
          on: {
            live: () => {
              publish({ ...snapshot, opened: true, offline: false, refused: false });
              land();
              if (cursor === undefined && collection.size < SHORT_TAIL) void loadOlder();
            },
            offline: () => {
              publish({ ...snapshot, opened: true, offline: true, refused: false });
              if (cursor === undefined) void loadOlder();
            },
            hidden: () => {
              link.close();
              publish({ ...snapshot, opened: true, hidden: true, refused: false });
            },
            log: (event) => {
              const decoded = Schema.decodeUnknownOption(Schema.fromJsonString(containerLogEventSchema))(event.data);
              if (decoded._tag === "None") return;
              if (decoded.value.type === "record") {
                recovered(decoded.value.record.machineId, decoded.value.record.containerId);
                pending.push(decoded.value.record); flush ??= setTimeout(land, snapshot.opened ? 100 : 16);
              } else if (decoded.value.type === "source_gone") {
                recovered(decoded.value.machineId, decoded.value.containerId);
              } else {
                const { type: _, machineId, containerId, ...reason } = decoded.value;
                const listed = runtime.get(`machine:${machineId}`);
                const machineName = (listed?.kind === "machine" ? listed.row?.name : undefined) ?? [...collection.values()].find(row => row.machineId === machineId)?.machineName ?? machineId;
                const { [containerId]: __, ...failed } = snapshot.missing.live[machineId]?.failed ?? {};
                publish({ ...snapshot, missing: { ...snapshot.missing, live: { ...snapshot.missing.live, [machineId]: { machineName, failed: { ...failed, [containerId]: reason } } } } });
              }
            },
          },
        });
        let stop: (() => void) | null = null;
        link = {
          open: () => {
            if (stop || viewers === 0 || snapshot.hidden || snapshot.searching) return;
            controller = new AbortController();
            stop = open();
          },
          // Lines written while it's closed aren't replayed past the tail, so the reopened stream's lines replace the log.
          close: () => {
            if (!stop) return;
            clearTimeout(flush); flush = undefined; pending = []; stop(); stop = null; controller.abort();
            replace = collection.size > 0;
            if (snapshot.historyPending) publish({ ...snapshot, historyPending: false });
          },
        };
        link.open();
        return () => {
          pending = [];
          land = () => {};
          following = true;
          link.close();
          link = { open: () => {}, close: () => {} };
          replace = false;
          resetHistory();
          publish(INITIAL);
          // The library explicitly returns a cleanup function or a cleanup handle.
          // oxlint-disable-next-line anti-slop/no-runtime-typeof
          if (typeof local === "function") local(); else local?.cleanup?.();
        };
      },
    },
  });
  // A Service's own lines count against the limit, so other Services' loaded lines never shut its history out.
  const scrollback = () => {
    if (!focused) return collection.size;
    let lines = 0;
    for (const row of collection.values()) if (row.serviceName === focused) lines++;
    return lines;
  };
  async function loadOlder() {
    if (controller.signal.aborted || snapshot.historyPending || cursor === null || scrollback() >= SCROLLBACK_LIMIT) return;
    const streamSignal = controller.signal;
    const begun = generation;
    const term = snapshot.searching;
    const service = focused;
    const cancelHistory = () => { void scope.queryClient.cancelQueries({ queryKey: [id, "history"] }); };
    streamSignal.addEventListener("abort", cancelHistory, { once: true });
    publish({ ...snapshot, historyPending: true, historyError: false });
    try {
      const oldest = () => earliest(collection.values());
      const reached = oldest();
      let failures: readonly MissingServer[] = [];
      // Each read follows the last page's cursor; a page the live tail already had dedupes by its lines' ids.
      for (let read = 0; read < OVERLAP_PAGES && cursor !== null; read++) {
        const from = cursor;
        const page: typeof containerLogPageSchema.Type = await scope.queryClient.fetchQuery({
          queryKey: [id, "history", term, service, from ?? null],
          staleTime: query => from !== undefined && query.state.data?.failures.length === 0 ? Infinity : 0,
          queryFn: async ({ signal }) => {
            const response = await fetch(LOG_ROUTES.lines, {
              method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ...selection, cursor: from, contains: term || undefined, service: service || undefined }), signal: AbortSignal.any([signal, streamSignal]),
            });
            if (!response.ok) throw new Error("Could not load older logs.");
            return Schema.decodeUnknownSync(containerLogPageSchema)(await response.json());
          },
        });
        streamSignal.throwIfAborted();
        if (generation !== begun) break;
        mergeContainerHistory(collection, page.rows, stored);
        cursor = page.cursor;
        failures = page.failures;
        const now = oldest();
        if (failures.length || reached === null || (now !== null && now < reached)) break;
      }
      publish({ ...snapshot, missing: { ...snapshot.missing, history: failures }, historyPending: false });
    } catch {
      if (!streamSignal.aborted) publish({ ...snapshot, historyPending: false, historyError: true });
    } finally {
      streamSignal.removeEventListener("abort", cancelHistory);
    }
  }
  /**
   * Searches the stored history of every Server in the selection, newest first, in place of the live tail. An empty
   * term clears it and the live tail comes back.
   */
  function search(raw: string) {
    const term = raw.trim();
    if (term === snapshot.searching) return;
    link.close();
    resetHistory();
    restartContainerLogs(collection, []);
    replace = false;
    controller.abort();
    controller = new AbortController();
    publish({ ...snapshot, searching: term, missing: { ...snapshot.missing, history: [] }, historyPending: false, historyError: false });
    if (term) void loadOlder();
    else {
      following = true;
      link.open();
      if (focused) void loadOlder();
    }
  }
  /**
   * Reads the stored lines of one Service of the Environment, or of all of them with an empty name. The live tail stays
   * open; the viewer's filter shows only the Service's lines.
   */
  function focus(name: string) {
    if (name === focused) return;
    focused = name;
    // The lines already held keep their keys, whichever Service they belong to, so the next read lands only the new ones.
    cursor = undefined;
    generation++;
    controller.abort();
    controller = new AbortController();
    publish({ ...snapshot, historyPending: false, historyError: false });
    if (name || snapshot.searching) void loadOlder();
  }
  return {
    collection, loadOlder, search, focus,
    /** A viewer on screen keeps the stream open; it closes once the last one leaves. Returns the leave. */
    view() {
      viewers++;
      clearTimeout(closing);
      link.open();
      return () => {
        viewers--;
        // Deferred, so a viewer remounting at once keeps the connection.
        if (viewers === 0) closing = setTimeout(() => { if (viewers === 0) link.close(); });
      };
    },
    /** Whether the viewer is at the newest line; live lines land only then. */
    follow(at: boolean) {
      if (at === following) return;
      following = at;
      if (at) land();
    },
    get hasOlder() { return cursor !== null; },
    get signal() { return controller.signal; },
    getSnapshot: () => snapshot,
    subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; },
  };
}

function earliest(rows: Iterable<ContainerLogRow>) {
  let min: bigint | null = null;
  for (const row of rows) if (min === null || BigInt(row.timestamp) < min) min = BigInt(row.timestamp);
  return min;
}

const streams = cachedByCollectionScope(() => new Map<string, ReturnType<typeof createLogStream>>());
export function getContainerLogStream(selection: ContainerLogSelection, scope: CollectionScope) {
  const cache = streams(selection.organizationSlug, scope);
  const key = JSON.stringify([selection.projectSlug, selection.environmentSlug, selection.deploymentId, selection.serviceId, selection.serviceIdentity]);
  let stream = cache.get(key);
  if (!stream) {
    stream = createLogStream(`container-logs:${scope.sessionId}:${scope.userId}:${selection.organizationSlug}:${key}`, selection, scope);
    cache.set(key, stream);
  }
  return stream;
}
