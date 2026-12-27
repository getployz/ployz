// @vitest-environment jsdom

import type { ContainerObservation, Patch, RequestedServiceSpec, RuleInstall, ServiceId } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, Outlet, RouterProvider } from "@tanstack/react-router";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import * as drafts from "#/modules/drafts/drafts.functions";
import type { Staging } from "#/modules/drafts/drafts.server";
import { containerFixture } from "#/modules/runtime/runtime-rows.test-fixture";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import * as approval from "#/modules/passkeys/passkey-approval";
import { signDeploy } from "../deploy-plan";
import { Fleet, readNamespace } from "../live-cluster";
import * as functions from "../live-cluster.functions";
import { LiveClusterContext } from "../live-cluster-provider";
import { heldRulesQuery, liveNamespaceQuery, repositoryNamesQuery, serviceVersionsQuery } from "../live-cluster.queries";
import { readHeldRules, reviewPush } from "../push-rules";
import { firstBuildsQueryOptions, stagingQueryOptions } from "../staging.queries";
import { HistoryPage } from "./history-page";
import { LiveEnvironment } from "./live-environment";
import { ServicePage } from "./service-page";

const NAMESPACE = "shop--prod";
const PLACE = { organizationSlug: "ada", projectSlug: "shop", environmentSlug: "prod" };
/** A real 32-byte X25519 public key, standing in for the Cluster's Sealing key. */
const KEY = "3p7bfXt9wbTTW2HC7OQ1Nhm6ahdqYXLnXHLfjXaQHC8=";
const image = (digit: string) => `nginx@sha256:${digit.repeat(64)}`;
const serviceId = (name: string) => (name === "web" ? "a" : "b").repeat(32) as ServiceId;
const running = (name: string, runs = image("1")) => {
  const copy = containerFixture("1".repeat(32), serviceId(name).repeat(2));
  return { ...copy, namespace: NAMESPACE, resolved_spec: {
    ...copy.resolved_spec, service_id: serviceId(name), name, mode: { mode: "replicated", replicas: 1 }, container: { ...copy.resolved_spec.container, image: runs },
  } } as ContainerObservation;
};
const { service_id: _, ...api } = running("api").resolved_spec;
const greeting = { namespace: NAMESPACE, services: { [serviceId("web")]: { edit: { name: "web", edits: [{ var: { key: "GREETING", from: null, to: "two" } }] } } } } as Patch;
const toImage = (from: string, to: string): Patch => ({ namespace: NAMESPACE, services: { [serviceId("web")]: { edit: { name: "web", edits: [{ image: { from: image(from), to: image(to) } }] } } } });
const staged = (...names: string[]): Staging => ({
  namespace: NAMESPACE, sources: {}, revision: names.length, updatedAt: null, author: null, problem: null, handed: [], landing: [],
  patch: { namespace: NAMESPACE, services: Object.fromEntries(names.map((name) =>
    [serviceId(name), { edit: { name, edits: [{ image: { from: image("1"), to: image("2") } }] } }])),
    new: [api] },
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** The Environment, whose Services run the image `runs`, with `web` staged at `path`, and `unshipped` whose first builds run, its history beside it, on a Fleet that finished connecting or didn't yet. */
async function openPage(settled: boolean, path = "?details=true", held: { rules: RuleInstall[] } | null = null, unshipped: RequestedServiceSpec[] = [], runs = image("1")) {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const machine = { call: async (command: string) => command === "list_containers" ? { containers: [running("web", runs), running("db", runs)] } : command === "list_rules" && held !== null ? held : {} } as Machine;
  const fleet = new Fleet([{ id: "1".repeat(32), name: "one", region: null, machine, problem: null }], held === null ? null : KEY, settled, "visit");
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const staging = stagingQueryOptions("ada", NAMESPACE).queryKey;
  client.setQueryData(liveNamespaceQuery(fleet, NAMESPACE).queryKey, await readNamespace(fleet, NAMESPACE));
  client.setQueryData(repositoryNamesQuery("ada").queryKey, []);
  client.setQueryData(organizationStateQueryOptions("ada").queryKey, asTestDouble<never>()({ addFromGithub: true }));
  const stage = (now: Staging) => {
    vi.spyOn(functions, "environmentStagingServerFn").mockResolvedValue(now);
    client.setQueryData(staging, now);
  };
  stage(held === null ? staged("web") : { ...staged("web"), patch: { ...greeting, new: unshipped } });
  client.setQueryData(firstBuildsQueryOptions("ada", NAMESPACE, true).queryKey, Object.fromEntries(unshipped.map(({ name }) =>
    [name, { state: "building" as const, commit: "1".repeat(40), reason: null }])));

  const root = createRootRoute();
  const signedIn = createRoute({ getParentRoute: () => root, id: "_protected", context: () => ({ session: { session: { id: "session" }, user: { id: "ada" } } }) });
  const organization = createRoute({ getParentRoute: () => signedIn, path: "cloud/$organizationSlug" });
  const project = createRoute({ getParentRoute: () => organization, id: "_project" });
  const environment = createRoute({ getParentRoute: () => project, path: "$projectSlug/$environmentSlug" });
  const canvas = createRoute({ getParentRoute: () => environment, id: "_canvas", component: () => <><LiveEnvironment namespace={NAMESPACE}><Outlet /></LiveEnvironment><HistoryPage place={PLACE} namespace={NAMESPACE} /></> });
  const index = createRoute({ getParentRoute: () => canvas, path: "/" });
  const service = createRoute({ getParentRoute: () => canvas, path: "services/$serviceId", component: () => <ServicePage params={{ ...PLACE, ...service.useParams() }} namespace={NAMESPACE} /> });
  const router = createRouter({
    routeTree: root.addChildren([signedIn.addChildren([organization.addChildren([project.addChildren([environment.addChildren([canvas.addChildren([index, service])])])])])]),
    history: createMemoryHistory({ initialEntries: [`/cloud/ada/shop/prod${path}`] }),
  });
  const page = (reached: Fleet) => (
    <QueryClientProvider client={client}>
      <LiveClusterContext.Provider value={{ organizationSlug: "ada", state: { kind: "open", fleet: reached, until: 0 }, connect: () => {}, sealed: new Set() }}>
        <RouterProvider router={router as never} />
      </LiveClusterContext.Provider>
    </QueryClientProvider>
  );
  const { rerender } = render(page(fleet));
  /** The last dial ends, and the Fleet it leaves answers no read yet. */
  const settle = () => {
    const silent = { call: async (_command: string) => await new Promise<object>(() => {}) } as Machine;
    const settledFleet = new Fleet([{ id: "1".repeat(32), name: "one", region: null, machine: silent, problem: null }], KEY, true, "visit");
    for (const each of [fleet, settledFleet]) {
      client.setQueryData(serviceVersionsQuery(each, serviceId("web")).queryKey, [{ digest: `sha256:${"9".repeat(64)}`, spec: { ...running("web").resolved_spec, container: { ...running("web").resolved_spec.container, image: image("9") } }, signed: [], kept_at: 1, buildGone: false }]);
    }
    rerender(page(settledFleet));
  };
  /** `web` staged from GitHub alone, its first build in `state`. */
  const firstBuild = (state: "building" | "failed") => act(() => {
    const web = { ...api, name: "web-2", container: { ...api.container, image: "ployz-build/web-2:pending" } };
    const source = { repository: "acme/shop", repositoryId: 42, ownerId: 7, installationId: 1, branch: "main", rootDir: "/", build: { buildMethod: "dockerfile" as const, dockerfilePath: null, command: null } };
    client.setQueryData(firstBuildsQueryOptions("ada", NAMESPACE, true).queryKey, { "web-2": { state, commit: "1".repeat(40), reason: state === "failed" ? "The Dockerfile has no FROM." : null } });
    client.setQueryData(staging, { ...staged(), patch: { namespace: NAMESPACE, new: [web] }, sources: { "web-2": source } });
  });
  /** What the Servers answer changes: `web` runs another image, or the rules they hold are read again. */
  const pushLands = () => act(async () => {
    const read = await readNamespace(fleet, NAMESPACE);
    const newer = read.installed.map((spec) => spec.name === "web" ? { ...spec, container: { ...spec.container, image: image("3") } } : spec);
    client.setQueryData(liveNamespaceQuery(fleet, NAMESPACE).queryKey, { ...read, installed: newer });
  });
  const rereadRules = () => act(() => client.invalidateQueries({ queryKey: heldRulesQuery(fleet).queryKey }));
  const unstage = () => act(() => stage({ ...staged(), patch: { namespace: NAMESPACE } }));
  return { settle, firstBuild, unstage, pushLands, rereadRules, restage: (...names: string[]) => act(() => stage(staged(...names))), hold: (now: Partial<Staging>) => act(() => stage({ ...staged(), ...now })) };
}

it("leaves only the Deploy in Details within reach while Details is open, so an edit it doesn't show is never signed", async () => {
  const { restage } = await openPage(true);
  const details = await screen.findByRole("region", { name: "Resource inspector" });
  restage("web", "db");
  await screen.findByText("2 changes");

  const changes = within(details).getByRole("list", { name: "Changes" });
  expect(within(changes).queryByText("db")).toBeNull();
  const reachable = screen.getAllByRole("button", { name: "Deploy" }).filter((button) => button.closest("[inert]") === null);
  expect(reachable).toEqual([within(details).getByRole("button", { name: "Deploy" })]);
});

/** The rule that ships `names` on every push to main, as a person signed it. */
async function ruleFor(...names: string[]) {
  const fleet = new Fleet([{ id: "1".repeat(32), name: "one", region: null, problem: null, machine: { call: async (command: string) => command === "list_containers" ? { containers: [] } : { rules: [] } } as Machine }], KEY);
  const added = names.map((name) => ({
    spec: { ...api, name, container: { ...api.container, image: `ployz-build/${name}:pending` } },
    source: { repository: "acme/shop", repository_id: 42, owner_id: 7, branch: "main", root_dir: "/", build: { buildMethod: "dockerfile" as const, dockerfilePath: null, command: null } },
  }));
  const push = await reviewPush(await readNamespace(fleet, NAMESPACE), {
    namespace: NAMESPACE, specs: [], removals: [], added, turnsOn: null, staging: {}, repositories: [],
  }, await readHeldRules(fleet));
  if (!push.ok) throw new Error(push.why);
  return (await signDeploy({ cluster: KEY, namespace: NAMESPACE, specs: [], rules: push.asked }, async (body) => ({ body, signatures: [] }))).rules;
}

it("signs only what Details showed, and shows it again when a branch's rule changed or a push landed since", async () => {
  const prompted = vi.fn(async () => null);
  Object.defineProperty(navigator, "credentials", { configurable: true, value: { get: prompted } });
  const held = { rules: await ruleFor("web") };
  const { pushLands, rereadRules } = await openPage(true, "?details=true", held);
  const details = await screen.findByRole("region", { name: "Resource inspector" });
  const deploy = async () => {
    await waitFor(() => expect(within(details).getByRole<HTMLButtonElement>("button", { name: "Deploy" }).disabled).toBe(false));
    await act(async () => { fireEvent.click(within(details).getByRole("button", { name: "Deploy" })); });
  };
  await within(details).findByText("acme/shop main");

  held.rules = await ruleFor("web", "db");
  await rereadRules();
  await deploy();
  await within(details).findByText(/db, web/u);
  expect(prompted).not.toHaveBeenCalled();

  await pushLands();
  await deploy();
  await waitFor(() => expect(within(details).getByRole<HTMLButtonElement>("button", { name: "Deploy" }).disabled).toBe(false));
  expect(prompted).not.toHaveBeenCalled();

  await deploy();
  await waitFor(() => expect(prompted).toHaveBeenCalledOnce());
});

it("deploys a change this page's last read of the Servers doesn't fit, once a fresh one does", async () => {
  const prompted = vi.fn(async () => null);
  Object.defineProperty(navigator, "credentials", { configurable: true, value: { get: prompted } });
  const { restage, pushLands } = await openPage(true, "", { rules: [] });
  await restage("web");
  await pushLands();
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));
  await waitFor(() => expect(prompted).toHaveBeenCalledOnce());
});

it.each([
  ["set back while the Deploy that changed it still runs", image("1"), toImage("2", "1"), [toImage("1", "2")]],
  ["changed again once the first Deploy of it landed", image("2"), toImage("1", "3"), []],
])("deploys an image %s", async (_, runs, patch, landing) => {
  const prompted = vi.fn(async () => null);
  Object.defineProperty(navigator, "credentials", { configurable: true, value: { get: prompted } });
  const { hold } = await openPage(true, "", { rules: [] }, [], runs);
  await hold({ patch, handed: [toImage("1", "2")], landing });
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));
  await waitFor(() => expect(prompted).toHaveBeenCalledOnce());
});

it("stages a setting over the value its page shows, and refuses one that was staged elsewhere since", async () => {
  const save = vi.spyOn(drafts, "stageDraftEditServerFn").mockImplementation(async () => ({ ...staged(), patch: { namespace: NAMESPACE } }));
  const { hold } = await openPage(true, `/services/${serviceId("web")}`, { rules: [] });
  await hold({ patch: { namespace: NAMESPACE } });
  const type = async (to: string) => {
    await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>(/^Image/u).value).toBe(image("1")));
    const box = screen.getByLabelText<HTMLInputElement>(/^Image/u);
    fireEvent.change(box, { target: { value: to } });
    await act(async () => { fireEvent.keyDown(box, { key: "Enter" }); });
  };
  const latest = vi.spyOn(functions, "environmentStagingServerFn").mockResolvedValue({ ...staged(), patch: toImage("1", "2") });
  const refused = vi.spyOn(toast, "error");
  await type(image("3"));
  await waitFor(() => expect(refused).toHaveBeenCalledWith("web changed elsewhere. Check it and set yours again."));
  expect(save).not.toHaveBeenCalled();

  latest.mockResolvedValue({ ...staged(), patch: { namespace: NAMESPACE } });
  await hold({ patch: { namespace: NAMESPACE } });
  await type(image("4"));
  await waitFor(() => expect(save).toHaveBeenCalledOnce());
});

it("takes no edit while a Deploy is being signed, so a value set back then isn't unstaged and live all the same", async () => {
  Object.defineProperty(navigator, "credentials", { configurable: true, value: { get: () => new Promise(() => {}) } });
  await openPage(true, `/services/${serviceId("web")}`, { rules: [] });
  const box = await screen.findByLabelText<HTMLInputElement>(/^Image/u);
  await waitFor(() => expect(box.disabled).toBe(false));
  fireEvent.click(await screen.findByRole("button", { name: "Deploy" }));
  await waitFor(() => expect(screen.getByLabelText<HTMLInputElement>(/^Image/u).disabled).toBe(true));
});

it("keeps a new Service's page open once it runs under its own ID", async () => {
  const { hold } = await openPage(true, "/services/new:web");
  await hold({ patch: { namespace: NAMESPACE } });
  expect(await screen.findByLabelText(/^Image/u)).toBeTruthy();
});

it.each([
  { live: [], covers: "db, web" },
  { live: ["slow"], covers: "db, slow, web" },
])("turns a branch on again from one Service's page for all it stopped, beside nothing staged, and builds only those at once, while $live already deploys", async ({ live, covers }) => {
  vi.spyOn(approval, "approve").mockImplementation(async ({ answer }) => answer(async (body) => ({ body, signatures: [] })));
  const handOff = vi.spyOn(functions, "handOffDeployServerFn").mockResolvedValue({ handedOff: true, waits: false });
  const { autoDeployRuleEndBody } = await import("@ployz/sdk/authority");
  const [on] = await ruleFor("web", "db", "gone");
  if (on === undefined) throw new Error("no rule");
  const { rule } = JSON.parse(on.rule.body);
  const added = live.length === 0 ? [] : await ruleFor(...live);
  const end = autoDeployRuleEndBody({ namespace: NAMESPACE, rules: [on.rule], sources: [], target: [] }, { rule, issued_at: Date.now(), signer: "passkey" });
  const { unstage } = await openPage(true, `/services/${serviceId("web")}`, { rules: [{ ...on, rule: { body: end.body, signatures: [] } }, ...added] }, [], `ployz-build/web@sha256:${"1".repeat(64)}`);

  await unstage();
  fireEvent.click(await screen.findByRole("button", { name: "Turn on deploy on push from acme/shop main" }));
  const details = await screen.findByRole("region", { name: "Resource inspector" });
  expect((await within(details).findByText(/^Deploy on push:/u)).textContent).toBe(`Deploy on push: acme/shop main → ${covers}. Anyone who can push to main can ship to them.`);
  expect(within(details).getByText(/^Deploys the newest commit on/u)).toBeTruthy();
  expect(within(within(details).getByRole("list", { name: "Services" })).getAllByRole("listitem").map((line) => line.textContent)).toEqual([
    expect.stringMatching(/^db: Dockerfile/u), expect.stringMatching(/^web: Dockerfile/u),
  ]);
  await act(async () => { fireEvent.click(within(details).getByRole("button", { name: "Deploy" })); });

  await waitFor(() => expect(handOff).toHaveBeenCalledOnce());
  const sent = handOff.mock.calls[0]?.[0].data;
  expect(sent).toMatchObject({ builds: [{ repositoryId: 42, branch: "main", services: ["db", "web"] }], shipped: JSON.stringify({ namespace: NAMESPACE }), removals: [] });
  const plan = JSON.parse(sent?.plan ?? "");
  expect([plan.specs, plan.versions]).toEqual([[], []]);
  expect(plan.rules.map((signed: RuleInstall) => JSON.parse(signed.rule.body))).toMatchObject([{ ended: false, services: covers.split(", ").map((name) => ({ name })) }]);
});

it("keeps a Service whose first build runs on deploy on push when another's settings are signed, and names one that was discarded", async () => {
  const held = { rules: await ruleFor("web", "slow") };
  const slow = { ...api, name: "slow", container: { ...api.container, image: "ployz-build/slow:pending" } } as RequestedServiceSpec;
  await openPage(true, "?details=true", held, [slow]);
  const line = () => screen.findByText(/^Deploy on push:/u).then((found) => found.textContent);
  expect(await line()).toBe("Deploy on push: acme/shop main → slow, web.");

  cleanup();
  await openPage(true, "?details=true", held);
  expect(await line()).toBe("Deploy on push: acme/shop main → web. It ends for slow, which was discarded.");
});

it("signs nothing while a Server is still being dialed, though Details is asked for", async () => {
  await openPage(false);
  const deploys = await screen.findAllByRole<HTMLButtonElement>("button", { name: /Deploy$/u });
  expect(deploys.map((button) => button.disabled)).toEqual([true]);
});

it("seals, places, rolls back and signs nothing from rows a Fleet still connecting gave, though its last dial just ended", async () => {
  const { settle } = await openPage(false, "/services/new:api");
  await screen.findByLabelText("Variable name");
  settle();
  fireEvent.click(screen.getByRole("button", { name: "Add from template" }));
  await screen.findByRole("dialog");
  const can = (element: HTMLElement) => !element.matches(":disabled, [aria-disabled=true], [data-disabled]");
  const every = (name: RegExp) => screen.getAllByRole("button", { name, hidden: true }).map(can);
  expect(can(screen.getByLabelText("Variable name"))).toBe(false);
  expect(can(screen.getByLabelText("Region"))).toBe(false);
  expect(every(/Roll back to this$/u)).toEqual([false]);
  expect(every(/Stage( and make its volume)?$/u)).toEqual([false]);
  expect(every(/Deploy$/u)).toEqual([false]);
});

it("offers no Deploy for a Service whose first build runs, and says why one that failed isn't live", async () => {
  const { firstBuild } = await openPage(true, "");
  await firstBuild("building");
  await screen.findByText("Building 1111111");
  expect(screen.queryByRole("button", { name: "Deploy" })).toBeNull();
  await firstBuild("failed");
  expect((await screen.findByRole("alert")).textContent).toBe("web-2 didn't go live. The Dockerfile has no FROM.");
  expect(screen.getAllByRole("button", { name: "Deploy" })).toHaveLength(1);
});
