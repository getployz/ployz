import "@tanstack/react-start/server-only";
import type { RuntimeTap } from "#/modules/runtime/runtime-hub.server";
import { clearsRows, type RuntimeEvent, type RuntimeRowOp } from "#/modules/runtime/runtime.collection";

/**
 * The ops one slow tab still has to receive, at most two per key: a put or a delete replaces whatever the key had
 * waiting, and an incomplete mark follows the row it marks. Memory is bounded by the rows, not the rate of change, and
 * a tab that falls behind gets each key's newest state, never a skipped change.
 */
export function makeRowsOutbox() {
  const waiting = new Map<string, RuntimeRowOp[]>();
  return {
    push(ops: readonly RuntimeRowOp[]) {
      for (const op of ops) {
        const key = `${op.kind}:${op.key}`;
        const held = waiting.get(key) ?? [];
        if (op.op !== "incomplete") waiting.set(key, [op]);
        else if (held.at(-1)?.op !== "incomplete") waiting.set(key, [...held, op]);
      }
    },
    get empty() {
      return waiting.size === 0;
    },
    /** Everything waiting, oldest key first, leaving the outbox empty. */
    take() {
      const ops = [...waiting.values()].flat();
      waiting.clear();
      return ops;
    },
    clear() {
      waiting.clear();
    },
  };
}

/**
 * One tab's stream of its Organization's runtime hub. `attach` hands the hub the tab and resolves to its detach. A
 * snapshot is sent whole, `runtime.snapshot` then `runtime.ready`; row ops wait in the tab's outbox while the stream is
 * full and go as one `runtime.rows` once it drains. A hub that closes ends the stream, and the browser reconnects.
 */
export function createRuntimeEventsResponse(input: {
  readonly request: Request;
  readonly attach: (tap: RuntimeTap) => Promise<() => Promise<void>>;
}) {
  const encoder = new TextEncoder();
  const outbox = makeRowsOutbox();
  let at: string | null = null;
  let flush = () => undefined;
  let cancel: () => Promise<void> = async () => undefined;

  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      let closed = false;
      let detach: (() => Promise<void>) | null = null;
      let heartbeat: ReturnType<typeof setInterval> | null = null;
      const room = () => (controller.desiredSize ?? 0) > 0;
      const write = (text: string) => {
        if (!closed) controller.enqueue(encoder.encode(text));
      };
      const send = ({ name, data }: RuntimeEvent) => write(`event: ${name}\ndata: ${JSON.stringify(data)}\n\n`);
      flush = () => {
        if (outbox.empty || !room()) return;
        send({ name: "runtime.rows", data: { ops: outbox.take(), at } });
      };
      const cleanup = async (closeController: boolean) => {
        if (closed) return;
        closed = true;
        outbox.clear();
        if (heartbeat) clearInterval(heartbeat);
        input.request.signal.removeEventListener("abort", onAbort);
        if (closeController) controller.close();
        try {
          await detach?.();
        } catch (cause) {
          console.error("[runtime] failed to detach from the runtime hub", cause);
        }
      };
      const onAbort = () => void cleanup(true);
      cancel = () => cleanup(false);
      input.request.signal.addEventListener("abort", onAbort, { once: true });

      controller.enqueue(encoder.encode("retry: 1000\n\n"));
      // A named event, not an SSE comment: the page watches for it to notice a stream gone silent.
      heartbeat = setInterval(() => {
        if (room()) write("event: ping\ndata: {}\n\n");
      }, 25_000);

      const tap: RuntimeTap = {
        status: (status) => {
          // Rows queued before a status that clears them would bring them back after it.
          if (clearsRows(status)) outbox.clear();
          send({ name: "runtime.status", data: status });
        },
        snapshot: (rows, snapshotAt) => {
          outbox.clear();
          at = snapshotAt;
          send({ name: "runtime.snapshot", data: { rows, at: snapshotAt } });
          send({ name: "runtime.ready", data: {} });
        },
        rows: (ops, opsAt) => {
          at = opsAt;
          outbox.push(ops);
          flush();
        },
        close: () => void cleanup(true),
      };
      input.attach(tap).then(
        (attached) => {
          if (closed) void attached();
          else detach = attached;
        },
        (cause) => {
          console.error("[runtime] couldn't attach to the runtime hub", cause);
          void cleanup(true);
        },
      );
    },
    pull() {
      flush();
    },
    cancel() {
      return cancel();
    },
  });

  return new Response(stream, {
    headers: {
      "Cache-Control": "no-cache, no-transform",
      Connection: "keep-alive",
      "Content-Type": "text/event-stream",
      "X-Accel-Buffering": "no",
    },
  });
}
