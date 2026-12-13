// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { toast } from "sonner";
import { afterEach, expect, it, vi } from "vitest";
import * as runs from "#/modules/volume-run/volume-run.functions";
import { member } from "#/modules/volume-run/volume-run.test-fixture";
import * as functions from "./volume-placement.functions";
import { useStagedPlacements } from "./volume-placement.hooks";
import type { PlacementRow } from "./volume-placement";

afterEach(() => vi.restoreAllMocks());

const environment = { project: "shop", environment: "production" };
const cached = (queryClient: QueryClient) => queryClient.getQueryCache().getAll().map((query) => query.state.data);

it("Discard all discards a staged restore the Servers haven't answered for yet, once the Store discard lands", async () => {
  const restore: PlacementRow = {
    volumeId: "vol-restored", environmentId: "env-1", mirrors: [], unreached: false, deploymentId: null,
    staged: {
      primary: "web-1".padEnd(32, "0") as never, mirrors: [], deletes: [],
      seed: { sourceVolumeId: "vol-source", sourceName: "data", dockerVolume: "shop_vol-restored", point: { guid: "1", name: "p", at: 1 } },
    },
  };
  vi.spyOn(functions, "listPlacementsServerFn").mockResolvedValue([restore] as never);
  vi.spyOn(runs, "inspectVolumeCopiesServerFn").mockReturnValue(new Promise(() => undefined) as never);
  const discarded = vi.spyOn(functions, "discardPlacementServerFn").mockResolvedValue({ ok: true, placement: null } as never);
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  // The Store discard already took the restore's Volume, so the canvas no longer lists it.
  const { result } = renderHook(() => useStagedPlacements("acme", environment, "env-1", []), { wrapper });
  await waitFor(() => expect(cached(queryClient)).toContainEqual([restore]));

  let storeDiscarded = false;
  result.current.discardAll(async () => { storeDiscarded = true; return undefined; });

  await waitFor(() => expect(discarded).toHaveBeenCalledWith({ data: { organizationSlug: "acme", volumeId: "vol-restored", environment } }));
  expect(storeDiscarded).toBe(true);
  expect(result.current.groups).toEqual([]);
});

it("Discard all discards one restore at a time, so no sibling finds the Environment held and stays staged", async () => {
  const restore = (volumeId: string): PlacementRow => ({
    volumeId, environmentId: "env-1", mirrors: [], unreached: false, deploymentId: null,
    staged: {
      primary: "web-1".padEnd(32, "0") as never, mirrors: [], deletes: [],
      seed: { sourceVolumeId: "vol-source", sourceName: "data", dockerVolume: `shop_${volumeId}`, point: { guid: "1", name: "p", at: 1 } },
    },
  });
  vi.spyOn(functions, "listPlacementsServerFn").mockResolvedValue([restore("vol-a"), restore("vol-b")] as never);
  vi.spyOn(runs, "inspectVolumeCopiesServerFn").mockReturnValue(new Promise(() => undefined) as never);
  const ends: (() => void)[] = [];
  const discarded = vi.spyOn(functions, "discardPlacementServerFn")
    .mockImplementation(() => new Promise((resolve) => ends.push(() => resolve({ ok: true, placement: null }))) as never);
  const error = vi.spyOn(toast, "error").mockReturnValue("");
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  const { result } = renderHook(() => useStagedPlacements("acme", environment, "env-1", []), { wrapper });
  await waitFor(() => expect(cached(queryClient)).toContainEqual([restore("vol-a"), restore("vol-b")]));

  act(() => result.current.discardAll(async () => undefined));

  await waitFor(() => expect(discarded).toHaveBeenCalledTimes(1));
  await act(async () => undefined);
  expect(discarded).toHaveBeenCalledTimes(1);
  act(() => ends[0]?.());
  await waitFor(() => expect(discarded).toHaveBeenCalledTimes(2));
  expect(discarded.mock.calls.map(([call]) => (call as { data: { volumeId: string } }).data.volumeId)).toEqual(["vol-a", "vol-b"]);
  act(() => ends[1]?.());
  await waitFor(() => expect(result.current.count).toBe(0));
  expect(error).not.toHaveBeenCalled();
});

it("leaves a Volume the Deploy deletes out of the copy loss, so only the Store's own deletion confirm accepts it", async () => {
  const id = (server: string) => server.padEnd(32, "0") as never;
  const dropsMirror: PlacementRow = {
    volumeId: "v1", environmentId: "env-1", mirrors: [id("web-2")], unreached: false, deploymentId: null,
    staged: { primary: id("web-1"), mirrors: [], deletes: [] },
  };
  vi.spyOn(functions, "listPlacementsServerFn").mockResolvedValue([dropsMirror] as never);
  vi.spyOn(runs, "inspectVolumeCopiesServerFn").mockResolvedValue([member("web-1", "writer"), member("web-2", "mirror")] as never);
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  const { result, rerender } = renderHook((change: "delete" | null) =>
    useStagedPlacements("acme", environment, "env-1", [{ id: "v1", name: "pg-data", change }]), { wrapper, initialProps: null as "delete" | null });
  await waitFor(() => expect(result.current.loss.accept).toEqual(["pg-data"]));

  rerender("delete");
  expect(result.current.loss.accept).toEqual([]);
  expect(result.current.loss.items).toEqual([]);
  expect(result.current.count).toBe(1);
});

it("dates a staged restore's point in Details once the day turns, with the Servers' answer unchanged", async () => {
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
  try {
    vi.setSystemTime(new Date(2026, 9, 11, 23, 59));
    const at = new Date(2026, 9, 11, 23, 55);
    const restore: PlacementRow = {
      volumeId: "vol-restored", environmentId: "env-1", mirrors: [], unreached: false, deploymentId: null,
      staged: {
        primary: "web-1".padEnd(32, "0") as never, mirrors: [], deletes: [],
        seed: { sourceVolumeId: "vol-source", sourceName: "data", dockerVolume: "shop_vol-restored", point: { guid: "1", name: "p", at: at.getTime() / 1000 } },
      },
    };
    vi.spyOn(functions, "listPlacementsServerFn").mockResolvedValue([restore] as never);
    vi.spyOn(runs, "inspectVolumeCopiesServerFn").mockResolvedValue([] as never);
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
    const { result } = renderHook(() => useStagedPlacements("acme", environment, "env-1", [{ id: "vol-restored", name: "data-2355", change: null }]), { wrapper });
    const shown = () => result.current.groups[0]?.rows[0]?.loss;
    for (let tick = 0; tick < 20 && shown() === undefined; tick++) await act(() => vi.advanceTimersByTimeAsync(10));

    const clock = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
    expect(shown()).toBe(`Changes after ${clock.format(at)} are not in data-2355`);
    await act(() => vi.advanceTimersByTimeAsync(2 * 60_000));
    const dated = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
    expect(shown()).toBe(`Changes after ${dated.format(at)} are not in data-2355`);
  } finally {
    vi.useRealTimers();
  }
});
