// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { JsonValue } from "@ployz/sdk";
import type { ReactNode } from "react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as scopes from "#/collections/use-collection-scope";
import * as functions from "#/modules/config-store/store.functions";
import * as tapFunctions from "#/modules/deploy-approval/deploy-tap.functions";
import { canvasQuery, storeViewOptions } from "#/modules/config-store/store-view.queries";
import { useStoreWriter } from "#/modules/config-store/store-write";
import * as lens from "#/modules/runtime/use-runtime-lens";
import type { PlacementRow } from "#/modules/volume-placement/volume-placement";
import type { PlacementLoss } from "#/modules/volume-placement/volume-placement.review";
import * as placements from "#/modules/volume-placement/volume-placement.functions";
import { useStagedPlacements } from "#/modules/volume-placement/volume-placement.hooks";
import * as runs from "#/modules/volume-run/volume-run.functions";
import { useStoreChangeActions } from "./useStoreChangeActions";

afterEach(() => {
  admittedIds.length = 0;
  saves.length = 0;
  cleanup();
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

const ref = { project: "shop", environment: "production" };
const refusal = (code: string, details: JsonValue) => ({ ok: false as const, refusal: { code, message: `refused: ${code}`, details } });
// The Store binds a loss it asks about to the review it planned: that version and the plan's digest.
const loss = { volumes: [{ id: "v", name: "pg-data", docker_volume: "ns_vol-v", deletes: [{ machine_id: "m1", name: "ns_vol-v" }] }], accept: ["pg-data"], version: "2:1:0:a1b2" };
// SAFETY: the hook reads nothing of an admitted Deployment but that it was.
const admitted = { ok: true, value: { written: "deployment", id: "d" } } as never;

const admittedIds: string[] = [];
const saves: boolean[] = [];
const NO_LOSS: PlacementLoss = { items: [], losesWrites: false, accept: [], version: (version) => version };
const shown = (version: string) => `${version}#loss-shown`;

function Deploy({ placementLoss, version = "2:1:0" }: { placementLoss: PlacementLoss; version?: string }) {
  const { deploy, save, discard, dialog, review } = useStoreChangeActions("acme", ref, version, (id) => admittedIds.push(id), placementLoss);
  const writer = useStoreWriter("acme");
  return <>
    <button type="button" onClick={() => deploy("  Ship the api  ")}>Deploy now</button>
    <button type="button" onClick={() => deploy("Keep the rest", { noPrune: true })}>Deploy, keep the rest</button>
    <button type="button" onClick={() => writer.edit({ environment: ref, changes: [{ op: "set", path: "web.replicas", value: 3 }] })}>Stage replicas</button>
    <button type="button" onClick={() => writer.commit({ command: "set_volume_storage", environment: ref, volume: "pg-data", storage: { kind: "docker" } })}>Stage storage</button>
    <button type="button" onClick={() => void save("  Save this draft  ").then((saved) => saves.push(saved))}>Save now</button>
    <button type="button" onClick={() => discard("web.replicas")}>Discard replicas</button>
    {review === null ? null : <button type="button" onClick={review.confirm}>Confirm</button>}
    {dialog}
  </>;
}

function setup(placementLoss = NO_LOSS) {
  const queryClient = new QueryClient();
  vi.spyOn(scopes, "useCollectionScope").mockReturnValue({ queryClient, sessionId: "session", userId: "user" });
  vi.spyOn(toast, "error").mockImplementation(() => "toast");
  // SAFETY: the hook reads only the Servers' ids and names.
  vi.spyOn(lens, "useRuntimeLens").mockReturnValue({ machines: [{ id: "m1", name: "hetzner-1" }] } as never);
  // SAFETY: after a write the writer refetches views these tests never read.
  vi.spyOn(functions, "readStoreViewServerFn").mockResolvedValue({ ok: true, value: {} } as never);
  const write = vi.spyOn(functions, "writeStoreServerFn");
  // Cloud plans the review the user sees, and no Server asks for a passkey.
  let review = "2:1:0";
  // SAFETY: with no passkey to ask for, a Deploy reads only its plan's version.
  vi.spyOn(tapFunctions, "prepareDeployTapServerFn").mockImplementation(async () => ({ kind: "plan", plan: { version: review }, tap: { kind: "off" } }) as never);
  // SAFETY: a Save that signs no rule reads only that it is off.
  vi.spyOn(tapFunctions, "prepareSaveTapServerFn").mockResolvedValue({ kind: "off" } as never);
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>;
  const { rerender } = render(<Deploy placementLoss={placementLoss} />, { wrapper });
  const admits = () => write.mock.calls.map(([call]) => call?.data.command);
  const shows = (version: string) => {
    review = version;
    rerender(<Deploy placementLoss={placementLoss} version={version} />);
  };
  return { write, admits, shows, queryClient };
}

/** A pointer press, as a browser sends it: down, then the click. */
function press(text: string) {
  act(() => {
    fireEvent.pointerDown(screen.getByText(text));
    fireEvent.click(screen.getByText(text));
  });
}

const edited = { ok: true, value: { written: "edited", environment: { revision: 3 } } } as never;

it("awaits a pending blur edit when Deploy is clicked, then deploys the updated review version seamlessly", async () => {
  const test = setup();
  let land: (value: typeof edited) => void = () => {};
  test.write.mockReturnValueOnce(new Promise<typeof edited>((resolve) => { land = resolve; })).mockResolvedValueOnce(admitted);

  // Pressing Deploy leaves the field, which stages its draft; the click lands in the same gesture.
  act(() => {
    fireEvent.click(screen.getByText("Stage replicas"));
    fireEvent.click(screen.getByText("Deploy now"));
  });
  await waitFor(() => expect(test.write).toHaveBeenCalledTimes(1));
  expect(admittedIds).toEqual([]);

  // The blur edit settles and updates the review version; Deploy proceeds without needing a second click.
  test.shows("3:1:0");
  land(edited);
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()).toMatchObject([
    { command: "edit", changes: [{ path: "web.replicas", value: 3 }] },
    { command: "admit", version: "3:1:0", message: "Ship the api" },
  ]);
  expect(toast.error).not.toHaveBeenCalled();
});

it("uses the fresh cached diff version from the awaited edit's canvas answer without waiting for a prop rerender", async () => {
  const test = setup();
  const scope = { queryClient: test.queryClient, sessionId: "session", userId: "user" };
  const canvasKey = storeViewOptions("acme", scope, canvasQuery(ref)).queryKey;
  const env = (revision: number) => ({ id: "env", project: "shop", name: "production", revision });
  test.queryClient.setQueryData<unknown>(canvasKey, {
    ok: true,
    value: { view: "canvas", environment: env(2), diff: { environment: env(2), version: "2:1:0" } },
  });
  let land: (value: typeof edited) => void = () => {};
  test.write.mockReturnValueOnce(new Promise<typeof edited>((resolve) => { land = resolve; })).mockResolvedValueOnce(admitted);
  vi.spyOn(tapFunctions, "prepareDeployTapServerFn").mockResolvedValueOnce({ kind: "plan", plan: { version: "3:1:0" }, tap: { kind: "off" } } as never);

  act(() => {
    fireEvent.click(screen.getByText("Stage replicas"));
    fireEvent.click(screen.getByText("Deploy now"));
  });
  await waitFor(() => expect(test.write).toHaveBeenCalledTimes(1));

  // Notice: `test.shows` is NOT called; the new diff version arrives solely via the edit's answer in the cache.
  test.queryClient.setQueryData<unknown>(canvasKey, {
    ok: true,
    value: { view: "canvas", environment: env(3), diff: { environment: env(3), version: "3:1:0" } },
  });
  land(edited);
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()[1]).toMatchObject({ command: "admit", version: "3:1:0" });
});

it("aborts Deploy without admitting when the awaited pending edit is refused", async () => {
  const test = setup();
  let land: (value: ReturnType<typeof refusal>) => void = () => {};
  test.write.mockReturnValueOnce(new Promise<ReturnType<typeof refusal>>((resolve) => { land = resolve; }));

  act(() => {
    fireEvent.click(screen.getByText("Stage replicas"));
    fireEvent.click(screen.getByText("Deploy now"));
  });
  land(refusal("invalid_argument", null));
  await waitFor(() => expect(test.queryClient.isMutating()).toBe(0));
  await act(() => Promise.resolve());
  expect(test.write).toHaveBeenCalledTimes(1);
  expect(admittedIds).toEqual([]);
});

it("deploys seamlessly when a blur edit settled between pointerdown and click", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(edited).mockResolvedValueOnce(admitted);

  // The press begins, then the field it leaves stages its draft, which saves and shows before the button comes up.
  fireEvent.pointerDown(screen.getByText("Deploy now"));
  act(() => { fireEvent.click(screen.getByText("Stage replicas")); });
  await waitFor(() => expect(test.queryClient.isMutating()).toBe(0));
  test.shows("3:1:0");
  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()).toMatchObject([
    { command: "edit" },
    { command: "admit", version: "3:1:0" },
  ]);
});

it("deploys seamlessly when Deploy is held down while a scalar edit finishes", async () => {
  const test = setup();
  let land: (value: typeof edited) => void = () => {};
  test.write.mockReturnValueOnce(new Promise<typeof edited>((resolve) => { land = resolve; })).mockResolvedValueOnce(admitted);
  press("Stage replicas");

  // The press begins while the draft still saves, which lands and shows before the button comes up.
  fireEvent.pointerDown(screen.getByText("Deploy now"));
  land(edited);
  await waitFor(() => expect(test.queryClient.isMutating()).toBe(0));
  test.shows("3:1:0");
  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()).toMatchObject([
    { command: "edit" },
    { command: "admit", version: "3:1:0" },
  ]);
});

it("deploys seamlessly when Space is held on Deploy while a scalar edit finishes", async () => {
  const test = setup();
  let land: (value: typeof edited) => void = () => {};
  test.write.mockReturnValueOnce(new Promise<typeof edited>((resolve) => { land = resolve; })).mockResolvedValueOnce(admitted);
  press("Stage replicas");

  const deploy = screen.getByText("Deploy now");
  fireEvent.keyDown(deploy, { key: " " });
  land(edited);
  await waitFor(() => expect(test.queryClient.isMutating()).toBe(0));
  test.shows("3:1:0");
  fireEvent.keyDown(deploy, { key: " ", repeat: true });
  act(() => { fireEvent.click(deploy); });
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()).toMatchObject([
    { command: "edit" },
    { command: "admit", version: "3:1:0" },
  ]);
});

it("deploys immediately on an assistive-tech click after a scalar edit has settled", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(edited).mockResolvedValueOnce(admitted);
  press("Stage replicas");
  await waitFor(() => expect(test.queryClient.isMutating()).toBe(0));
  test.shows("3:1:0");

  // Assistive tech activates the button without a pointer or key.
  act(() => { screen.getByText("Deploy now").click(); });
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()[1]).toMatchObject({ command: "admit", version: "3:1:0" });
});

it("sends nothing for a Deploy pressed while a Volume's storage still saves", async () => {
  const test = setup();
  let land: (value: never) => void = () => {};
  test.write.mockReturnValueOnce(new Promise((resolve) => { land = resolve; }));
  press("Stage storage");
  press("Deploy now");
  land({ ok: true, value: { written: "volume", environment: { revision: 3 } } } as never);
  await waitFor(() => expect(test.queryClient.isMutating()).toBe(0));
  expect(test.admits()).toMatchObject([{ command: "set_volume_storage" }]);
  expect(admittedIds).toEqual([]);
});

it("reports a Save pressed while a field's draft still stages as not saved, and sends nothing", async () => {
  const test = setup();
  test.write.mockReturnValueOnce(new Promise(() => {}));
  act(() => {
    fireEvent.click(screen.getByText("Stage replicas"));
    fireEvent.click(screen.getByText("Save now"));
  });
  await waitFor(() => expect(saves).toEqual([false]));
  expect(test.admits()).toMatchObject([{ command: "edit" }]);
  expect(toast.error).not.toHaveBeenCalled();
});

it("leaves a Deploy the Store refused for a review that moved elsewhere unadmitted, saying so", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(refusal("conflict", { revision: 5 }));
  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  await waitFor(() => expect(toast.error).toHaveBeenCalledWith("refused: conflict. Nothing deployed."));
  expect(test.admits()).toMatchObject([{ command: "admit", version: "2:1:0" }]);
  expect(admittedIds).toEqual([]);
});

it("asks before a Deploy deletes Volume data, then admits accepting exactly what the user read", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(refusal("confirmation_required", loss)).mockResolvedValueOnce(admitted);

  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  await screen.findByText("pg-data");
  expect(screen.getByText("hetzner-1")).toBeTruthy();
  expect(screen.getByText("Deletes data")).toBeTruthy();
  fireEvent.change(screen.getByPlaceholderText("shop/production"), { target: { value: "shop/production" } });
  fireEvent.click(screen.getByRole("button", { name: "Deploy" }));

  await waitFor(() => expect(test.write).toHaveBeenCalledTimes(2));
  expect(test.admits()).toMatchObject([
    { accept_volume_loss: [], version: "2:1:0", message: "Ship the api" },
    { accept_volume_loss: ["pg-data"], version: "2:1:0:a1b2", message: "Ship the api" },
  ]);
  await waitFor(() => expect(screen.queryByText("pg-data")).toBeNull());
  expect(toast.error).not.toHaveBeenCalled();
  expect(admittedIds).toHaveLength(1);
  expect(test.admits()[1]).toMatchObject({ id: admittedIds[0] });
});

it("keeps other services through the ask before a Deploy deletes Volume data", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(admitted).mockResolvedValueOnce(refusal("confirmation_required", loss)).mockResolvedValueOnce(admitted);

  press("Deploy now");
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  press("Deploy, keep the rest");
  await screen.findByText("pg-data");
  fireEvent.change(screen.getByPlaceholderText("shop/production"), { target: { value: "shop/production" } });
  fireEvent.click(screen.getByRole("button", { name: "Deploy" }));

  await waitFor(() => expect(admittedIds).toHaveLength(2));
  expect(test.admits()).toMatchObject([
    { admit: "deploy" },
    { admit: "deploy", accept_volume_loss: [], no_prune: true },
    { admit: "deploy", accept_volume_loss: ["pg-data"], no_prune: true },
  ]);
  // A Store from before no_prune refuses any field it doesn't know, so a Deploy that prunes leaves it out.
  expect(test.admits()[0]).not.toHaveProperty("no_prune");
});

it("lists a Deploy's copy deletion to confirm, then asks to type where before anything reaches the Store, and admits accepting the Volume", async () => {
  const test = setup({ items: [{ kind: "volume", name: "pg-data", detail: "web-2" }], losesWrites: false, accept: ["pg-data"], version: shown });
  test.write.mockResolvedValueOnce(admitted);

  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  fireEvent.click(await screen.findByText("Confirm"));
  await screen.findByText("web-2");
  expect(screen.getByText("Deletes data")).toBeTruthy();
  expect(test.write).not.toHaveBeenCalled();
  fireEvent.change(screen.getByPlaceholderText("shop/production"), { target: { value: "shop/production" } });
  fireEvent.click(screen.getByRole("button", { name: "Deploy" }));

  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.admits()).toMatchObject([{ admit: "deploy", accept_volume_loss: ["pg-data"], version: "2:1:0#loss-shown", message: "Ship the api" }]);
});

it("titles the ask Data loss when a restore drops writes", async () => {
  setup({ items: [{ kind: "volume", name: "pg-data", detail: "web-1" }], losesWrites: true, accept: ["pg-data"], version: shown });
  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  fireEvent.click(await screen.findByText("Confirm"));
  await screen.findByText("Data loss");
  expect(screen.queryByText("Deletes data")).toBeNull();
});

it("titles the ask Data loss when Cloud refuses a Deploy whose staged restore drops writes", async () => {
  const test = setup();
  const restore = { volumes: [{ name: "pg-data", deletes: [{ machine_id: "m1" }], loss: "writes" }], accept: ["pg-data"], version: "9:1:0.1" };
  test.write.mockResolvedValueOnce(refusal("confirmation_required", restore));

  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  await screen.findByText("pg-data");
  expect(screen.getByText("Data loss")).toBeTruthy();
  expect(screen.queryByText("Deletes data")).toBeNull();
});

describe("an open Data loss confirm across midnight", () => {
  const point = new Date(2026, 9, 11, 23, 55);
  const clock = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit" });
  const dated = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
    vi.setSystemTime(new Date(2026, 9, 11, 23, 59));
  });
  afterEach(() => vi.useRealTimers());

  function StagedDeploy() {
    const { loss } = useStagedPlacements("acme", ref, "env-1", [{ id: "vol-restored", name: "data-2355", change: null }]);
    const { deploy, dialog, review } = useStoreChangeActions("acme", ref, "2:1:0", () => undefined, loss);
    return <>
      <button type="button" onClick={() => deploy(null)}>{`Deploy ${loss.items.length}`}</button>
      {review === null ? null : <button type="button" onClick={review.confirm}>Confirm</button>}
      {dialog}
    </>;
  }

  it("dates a staged restore's point once the day turns", async () => {
    const test = setup();
    cleanup();
    const restore: PlacementRow = {
      volumeId: "vol-restored", environmentId: "env-1", mirrors: [], unreached: false, deploymentId: null,
      staged: {
        primary: "web-1".padEnd(32, "0") as never, mirrors: [], deletes: [],
        seed: { sourceVolumeId: "vol-source", sourceName: "data", dockerVolume: "shop_vol-restored", point: { guid: "1", name: "p", at: point.getTime() / 1000 } },
      },
    };
    vi.spyOn(placements, "listPlacementsServerFn").mockResolvedValue([restore] as never);
    vi.spyOn(runs, "inspectVolumeCopiesServerFn").mockResolvedValue([] as never);
    render(<QueryClientProvider client={test.queryClient}><StagedDeploy /></QueryClientProvider>);
    fireEvent.click(await screen.findByText("Deploy 1"));
    fireEvent.click(await screen.findByText("Confirm"));

    expect(await screen.findByText(`changes after ${clock.format(point)}`)).toBeTruthy();
    act(() => vi.advanceTimersByTime(2 * 60_000));
    expect(screen.getByText(`changes after ${dated.format(point)}`)).toBeTruthy();
  });

  it("dates the point of a restore Cloud refused once the day turns", async () => {
    const test = setup();
    const restore = { volumes: [{ name: "pg-data", deletes: [{ machine_id: "m1" }], loss: "writes", after: point.getTime() / 1000 }], accept: ["pg-data"], version: "9:1:0.1" };
    test.write.mockResolvedValueOnce(refusal("confirmation_required", restore));
    act(() => { fireEvent.click(screen.getByText("Deploy now")); });

    expect(await screen.findByText(`hetzner-1 · changes after ${clock.format(point)}`)).toBeTruthy();
    act(() => vi.advanceTimersByTime(2 * 60_000));
    expect(screen.getByText(`hetzner-1 · changes after ${dated.format(point)}`)).toBeTruthy();
  });
});

it("discards a Setting by its Store path, through the Environment's queue", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce({ ok: true, value: { written: "discarded", environment: { revision: 4 } } } as never);

  act(() => { fireEvent.click(screen.getByText("Discard replicas")); });
  await waitFor(() => expect(test.write).toHaveBeenCalledTimes(1));
  expect(test.admits()).toEqual([{ command: "discard", environment: ref, path: "web.replicas", version: "2:1:0", target: "head" }]);
});

it("fails closed when the Servers can't be checked: nothing to accept, and the Store's reason shows", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(refusal("unavailable", { volumes: ["pg-data"] }));

  act(() => { fireEvent.click(screen.getByText("Deploy now")); });
  await waitFor(() => expect(toast.error).toHaveBeenCalledWith("refused: unavailable. Nothing deployed."));
  expect(screen.queryByPlaceholderText("shop/production")).toBeNull();
  expect(test.write).toHaveBeenCalledTimes(1);
  expect(admittedIds).toEqual([]);
});

function Removing({ approved }: { approved: boolean }) {
  const { deploy, review } = useStoreChangeActions("acme", ref, "2:1:0", (id) => admittedIds.push(id), NO_LOSS, ["old-cron"]);
  return <>
    <button type="button" onClick={() => deploy(null, { noPrune: false, approved })}>Deploy removing</button>
    {review === null ? null : <>
      <ul>{review.extra.map((line) => <li key={line.key}>{`${line.subject} ${line.label}`}</li>)}</ul>
      <button type="button" onClick={review.cancel}>Cancel</button>
      <button type="button" onClick={review.confirm}>Confirm</button>
    </>}
  </>;
}

it("holds a bar Deploy that removes a service until Confirm, sending nothing on Cancel", async () => {
  const test = setup();
  cleanup();
  test.write.mockResolvedValueOnce(admitted);
  render(<QueryClientProvider client={test.queryClient}><Removing approved={false} /></QueryClientProvider>);

  press("Deploy removing");
  expect(await screen.findByText("old-cron Removed")).toBeTruthy();
  fireEvent.click(screen.getByText("Cancel"));
  await waitFor(() => expect(screen.queryByText("old-cron Removed")).toBeNull());
  expect(test.write).not.toHaveBeenCalled();

  press("Deploy removing");
  fireEvent.click(await screen.findByText("Confirm"));
  await waitFor(() => expect(admittedIds).toHaveLength(1));
});

it("deploys straight away from a press that already was the approval", async () => {
  const test = setup();
  cleanup();
  test.write.mockResolvedValueOnce(admitted);
  render(<QueryClientProvider client={test.queryClient}><Removing approved /></QueryClientProvider>);

  press("Deploy removing");
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(screen.queryByText("Confirm")).toBeNull();
});

it("admits one Deployment for a double click", async () => {
  const test = setup();
  let admit: (value: typeof admitted) => void = () => {};
  test.write.mockReturnValueOnce(new Promise<typeof admitted>((resolve) => { admit = resolve; }));

  act(() => {
    fireEvent.click(screen.getByText("Deploy now"));
    fireEvent.click(screen.getByText("Deploy now"));
  });
  admit(admitted);
  await waitFor(() => expect(admittedIds).toHaveLength(1));
  expect(test.write).toHaveBeenCalledTimes(1);
});

it("saves the optional message without admitting a deployment", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce({ ok: true, value: { written: "published" } } as never);
  fireEvent.click(screen.getByText("Save now"));
  await waitFor(() => expect(test.write).toHaveBeenCalledTimes(1));
  expect(test.admits()).toEqual([{ command: "publish", environment: ref, version: "2:1:0", accept_volume_loss: [], message: "Save this draft" }]);
  expect(admittedIds).toEqual([]);
  await waitFor(() => expect(saves).toEqual([true]));
});

it("reports a Save the Store refused as not saved", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(refusal("unavailable", { volumes: ["pg-data"] }));
  fireEvent.click(screen.getByText("Save now"));
  await waitFor(() => expect(saves).toEqual([false]));
  expect(toast.error).toHaveBeenCalledWith("refused: unavailable");
});

it("reports a Save as saved once the user accepts the data it deletes, and not saved when they cancel", async () => {
  const test = setup();
  test.write.mockResolvedValueOnce(refusal("confirmation_required", loss)).mockResolvedValueOnce({ ok: true, value: { written: "published" } } as never);
  fireEvent.click(screen.getByText("Save now"));
  await screen.findByText("pg-data");
  expect(saves).toEqual([]);
  fireEvent.change(screen.getByPlaceholderText("shop/production"), { target: { value: "shop/production" } });
  fireEvent.click(screen.getByRole("button", { name: "Save only" }));
  await waitFor(() => expect(saves).toEqual([true]));

  test.write.mockResolvedValueOnce(refusal("confirmation_required", loss));
  fireEvent.click(screen.getByText("Save now"));
  await screen.findByText("pg-data");
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(saves).toEqual([true, false]));
});

it("reports an earlier Save as not saved when a later one asks again", async () => {
  setup().write.mockResolvedValue(refusal("confirmation_required", loss));
  fireEvent.click(screen.getByText("Save now"));
  await screen.findByText("pg-data");
  fireEvent.click(screen.getByText("Save now"));
  await waitFor(() => expect(saves).toEqual([false]));
});
