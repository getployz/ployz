// @vitest-environment jsdom
import { QueryClient, QueryObserver } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { PendingJoin } from "#/modules/machines/add-server/passkey-join.server";
import { pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";

const shown = asTestDouble<PendingJoin>()({});
const inMs = (ms: number) => new Date(Date.now() + ms).toISOString();

/** The Servers page's pending joins read, answering `joins`, and how many times it asked so far. */
function watch(joinsExpectedUntil: string | null, joins: readonly PendingJoin[]) {
  const client = new QueryClient();
  const read = vi.fn(async () => joins);
  const options = (until: string | null) => ({ ...pendingJoinsQueryOptions("acme", until), queryFn: read });
  const observer = new QueryObserver(client, options(joinsExpectedUntil));
  const stop = observer.subscribe(() => undefined);
  return {
    reads: () => read.mock.calls.length,
    expect: (until: string | null) => observer.setOptions(options(until)),
    stop: () => {
      stop();
      client.clear();
    },
  };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("pending joins polling", () => {
  it("reads once and stays quiet while no join is expected or shown", async () => {
    const page = watch(null, []);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(page.reads()).toBe(1);
    page.stop();
  });

  it("polls every 5s once a claim makes a join expected, until its deadline passes", async () => {
    const page = watch(null, []);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(page.reads()).toBe(1);
    page.expect(inMs(7_000));
    await vi.advanceTimersByTimeAsync(10_000);
    expect(page.reads()).toBe(3);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(page.reads()).toBe(3);
    page.stop();
  });

  it("keeps polling while a join is shown, with no deadline", async () => {
    const page = watch(null, [shown]);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(page.reads()).toBe(4);
    page.stop();
  });
});
