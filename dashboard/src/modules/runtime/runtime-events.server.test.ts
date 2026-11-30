import { describe, expect, it, vi } from "vitest";
import { createRuntimeEventsResponse, makeRowsOutbox } from "#/modules/runtime/runtime-events.server";
import type { RuntimeTap } from "#/modules/runtime/runtime-hub.server";
import type { RuntimeRowOp } from "#/modules/runtime/runtime.collection";
import { containerRow, containerRowOf } from "#/test/runtime-rows-seed";

const put = (id: string): RuntimeRowOp => ({ op: "put", kind: "container", key: id, row: containerRow(id, "m1", "production/api") });
const del = (id: string): RuntimeRowOp => ({ op: "del", kind: "container", key: id });
const incomplete = (id: string): RuntimeRowOp => ({ op: "incomplete", kind: "container", key: id });
const sent = (ops: readonly RuntimeRowOp[]) => ops.map((op) => `${op.op} ${op.key}`);

/** A tab's stream, the tap the hub was handed, and a reader of the stream's events by name and data. */
async function tabStream() {
  let tap: RuntimeTap | undefined;
  const detach = vi.fn(async () => undefined);
  const abort = new AbortController();
  const response = createRuntimeEventsResponse({
    request: new Request("http://localhost/api/runtime/events", { signal: abort.signal }),
    attach: async (handed) => {
      tap = handed;
      return detach;
    },
  });
  const reader = response.body?.getReader() ?? expect.fail("no body");
  const decoder = new TextDecoder();
  const next = async () => {
    const chunk = await reader.read();
    if (chunk.done) return null;
    const text = decoder.decode(chunk.value);
    const name = /^event: (.*)$/m.exec(text)?.[1];
    const data = /^data: (.*)$/m.exec(text)?.[1];
    return name === undefined ? { text } : { name, data: JSON.parse(data ?? "null") as unknown };
  };
  await vi.waitFor(() => expect(tap).toBeDefined());
  return { response, reader, next, detach, abort, tap: tap ?? expect.fail("not attached") };
}

describe("makeRowsOutbox", () => {
  // Catches a slow tab missing a change, or a tab's queue growing with every change it can't take yet.
  it("keeps each key's newest state, and an incomplete mark after the row it marks", () => {
    const outbox = makeRowsOutbox();
    outbox.push([put("c1"), put("c2"), incomplete("c2")]);
    outbox.push([del("c1"), incomplete("c2"), put("c3"), put("c3")]);
    expect(sent(outbox.take())).toEqual(["del c1", "put c2", "incomplete c2", "put c3"]);
    expect(outbox.empty).toBe(true);

    outbox.push([incomplete("c4"), put("c4")]);
    expect(sent(outbox.take())).toEqual(["put c4"]);
  });
});

describe("createRuntimeEventsResponse", () => {
  it("sends the hub's status, its snapshot then ready, and its rows as server-sent events", async () => {
    const { response, next, tap, reader } = await tabStream();
    expect(response.headers.get("content-type")).toBe("text/event-stream");
    expect(await next()).toEqual({ text: "retry: 1000\n\n" });

    tap.status({ status: "live" });
    tap.snapshot([containerRowOf(containerRow("c1", "m1", "production/api"))], "2026-11-30T00:00:00Z");
    tap.rows([del("c1")], "2026-11-30T00:00:01Z");

    expect(await next()).toEqual({ name: "runtime.status", data: { status: "live" } });
    expect(await next()).toMatchObject({ name: "runtime.snapshot", data: { rows: [{ kind: "container", key: "c1" }], at: "2026-11-30T00:00:00Z" } });
    expect(await next()).toEqual({ name: "runtime.ready", data: {} });
    expect(await next()).toEqual({ name: "runtime.rows", data: { ops: [del("c1")], at: "2026-11-30T00:00:01Z" } });
    await reader.cancel();
  });

  it("holds row ops while the tab is behind and sends them as one message when it catches up", async () => {
    const { next, tap, reader } = await tabStream();
    // The stream's queue holds one message; the retry line fills it until the tab reads.
    tap.rows([put("c1")], "t1");
    tap.rows([put("c2")], "t2");
    tap.rows([del("c1")], "t3");

    expect(await next()).toEqual({ text: "retry: 1000\n\n" });
    expect(await next()).toEqual({ name: "runtime.rows", data: { ops: [del("c1"), put("c2")], at: "t3" } });
    await reader.cancel();
  });

  // Catches a tab whose stream the hub closed, as on a pairing change, left open and silent instead of reconnecting.
  it("ends the stream when the hub closes, so the browser reconnects", async () => {
    const { next, tap, detach } = await tabStream();
    await next();
    tap.status({ status: "reconnecting" });
    tap.close();
    expect(await next()).toEqual({ name: "runtime.status", data: { status: "reconnecting" } });
    expect(await next()).toBeNull();
    expect(detach).toHaveBeenCalledOnce();
  });

  it("detaches from the hub once when the tab goes, however it goes", async () => {
    const cancelled = await tabStream();
    await cancelled.reader.cancel();
    await cancelled.reader.cancel();
    expect(cancelled.detach).toHaveBeenCalledOnce();

    const aborted = await tabStream();
    aborted.abort.abort();
    aborted.tap.close();
    await vi.waitFor(() => expect(aborted.detach).toHaveBeenCalledOnce());
  });

  it("detaches at once from a hub that attached after the tab already went", async () => {
    let attached: (detach: () => Promise<void>) => void = () => undefined;
    const detach = vi.fn(async () => undefined);
    const response = createRuntimeEventsResponse({
      request: new Request("http://localhost/api/runtime/events"),
      attach: () => new Promise((resolve) => { attached = resolve; }),
    });
    await response.body?.cancel();
    attached(detach);
    await vi.waitFor(() => expect(detach).toHaveBeenCalledOnce());
  });
});
