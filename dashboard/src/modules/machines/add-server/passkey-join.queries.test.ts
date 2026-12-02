// @vitest-environment jsdom
import { QueryClient, QueryObserver } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import type { PendingJoin } from "#/modules/machines/add-server/passkey-join.server";
import { claimsLiveQueryOptions, pendingJoinsQueryOptions } from "#/modules/machines/add-server/passkey-join.queries";

const shown = asTestDouble<PendingJoin>()({});
const inMs = (ms: number) => new Date(Date.now() + ms);

function watch(claimsLiveUntil: Date | null, joins: readonly PendingJoin[]) {
  const client = new QueryClient();
  const read = vi.fn(async () => joins);
  const options = (until: Date | null) => ({ ...pendingJoinsQueryOptions("acme", until), queryFn: read });
  const observer = new QueryObserver(client, options(claimsLiveUntil));
  const stop = observer.subscribe(() => undefined);
  return {
    reads: () => read.mock.calls.length,
    expect: (until: Date | null) => observer.setOptions(options(until)),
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

  it("reads the claim deadline again when a claim lands while the first read is still out", async () => {
    const client = new QueryClient();
    const deadline = inMs(60_000);
    let claimed = false;
    const read = vi.fn(() => {
      const answer = claimed ? deadline : null;
      return new Promise<Date | null>((resolve) => setTimeout(() => resolve(answer), 100));
    });
    const observer = new QueryObserver(client, { ...claimsLiveQueryOptions("acme"), queryFn: read });
    const stop = observer.subscribe(() => undefined);
    await vi.advanceTimersByTimeAsync(10);
    claimed = true;
    void client.invalidateQueries({ queryKey: claimsLiveQueryOptions("acme").queryKey });
    await vi.advanceTimersByTimeAsync(500);
    expect(observer.getCurrentResult().data).toEqual(deadline);
    stop();
    client.clear();
  });
});
