// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { tolerateForeignDom } from "#/lib/foreign-dom";
import { asTestDouble } from "#/lib/test-double";
import type { ClusterNameControl } from "#/modules/cluster-name/cluster-name.hooks";
import * as doorsFunctions from "#/modules/ingress/doors.functions";
import type { MachineId } from "@ployz/sdk";
import type { InstallCodeServer } from "#/modules/machines/add-server/install-code";
import * as installCodeFunctions from "#/modules/machines/add-server/install-code.functions";
import type { PendingJoin } from "#/modules/machines/add-server/join-refusal";
import * as passkeyJoinFunctions from "#/modules/machines/add-server/passkey-join.functions";
import * as memberFunctions from "#/modules/organization/members.functions";
import { membersKey } from "#/modules/organization/members.queries";
import { forgetCloudflare, holdCloudflare, readHeldCloudflare } from "#/modules/ingress/cloudflare-setup";
import type { TrafficPlan } from "#/modules/organization-setup/organization-setup";
import type { TrafficPlanControl } from "#/modules/organization-setup/organization-setup.hooks";
import { FirstRunCard } from "./first-run-card";

const rename = vi.fn();
/** The Organization's saved traffic plan, which the install line founds with, and the order it was saved and minted in. */
const saved = { plan: null as TrafficPlan | null, order: [] as string[] };
const traffic = {
  get plan() { return saved.plan; },
  choose: (plan: TrafficPlan) => {
    saved.plan = plan;
    saved.order.push("plan");
    return Promise.resolve();
  },
  /** As the real one does once Cloud checked the token: the plan saved, the token held in this tab. */
  chooseTunnel: async ({ token, zone }) => {
    const checked = await doorsFunctions.checkCloudflareServerFn({ data: { organizationSlug: "ada", token, zone } });
    holdCloudflare("ada", { kind: "waiting", token, zone: checked.zone });
    saved.plan = { kind: "tunnel", zone: checked.zone };
    saved.order.push("plan");
  },
} satisfies TrafficPlanControl;
const cluster = { name: asTestDouble<ClusterNameControl>()({ view: { state: "current", name: "ada" }, rename }), traffic };

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  rename.mockReset();
  forgetCloudflare("ada");
  saved.plan = null;
  saved.order = [];
});

const owner = () => {
  const client = new QueryClient();
  client.setQueryData(membersKey("ada"), { members: [{ you: true, role: "owner", name: "Ada", email: "ada@example.com", joined_at: "2026-10-01T00:00:00Z" }], invites: [], mail: false, support: false });
  return client;
};

const CODE = "abcd-efgh-6ncn-qpn5-dng4-mtdj";
const code = (servers: number) => ({
  kind: "code" as const, id: "00000000-0000-4000-8000-000000000001", code: CODE, servers, expiresAt: "2026-10-24T10:00:00Z",
  account: "ada@example.com", ingressClosed: saved.plan?.kind === "tunnel", cloudOrigin: "https://ployz.dev", ployzVersion: "1.2.3",
});
const minted = () => vi.spyOn(installCodeFunctions, "mintInstallCodeServerFn").mockImplementation(({ data }) => {
  saved.order.push("mint");
  return Promise.resolve(code(data.servers));
});
const progress = (servers: Omit<InstallCodeServer, "machineId">[] = [], machineIds: (string | null)[] = []) =>
  vi.spyOn(installCodeFunctions, "installCodeProgressServerFn").mockResolvedValue({
    claimed: servers.length,
    servers: servers.map((server, index) => ({ ...server, machineId: (machineIds[index] ?? null) as MachineId | null })),
  });
const waitingFor = (...joins: { id: string; name: string }[]) => vi.spyOn(passkeyJoinFunctions, "pendingPasskeyJoinsServerFn").mockResolvedValue(joins.map(({ id, name }) =>
  asTestDouble<PendingJoin>()({ join: { machine: { id, name } }, code: `code-${id}`, expected: null, credentialId: null, cliApproving: false })));
const LINE = `curl -fsSL https://ployz.sh | sh -s -- 1.2.3 join ${CODE}`;

it("makes a code once your role allows it, without a click", async () => {
  let resolve!: (members: Awaited<ReturnType<typeof memberFunctions.listMembersServerFn>>) => void;
  vi.spyOn(memberFunctions, "listMembersServerFn").mockReturnValue(new Promise((settle) => { resolve = settle; }));
  const create = minted();
  progress();
  render(<QueryClientProvider client={new QueryClient()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(create).not.toHaveBeenCalled();
  await act(async () => resolve({ members: [{ you: true, role: "owner", name: "Ada", email: "ada@example.com", joined_at: "2026-10-01T00:00:00Z" }], invites: [], mail: false, support: false }));
  expect(await screen.findByText(LINE, { exact: false })).toBeTruthy();
  expect(create).toHaveBeenLastCalledWith({ data: { organizationSlug: "ada", servers: 1, resume: true } });
  expect(screen.getByText("Works for one server, for 24 hours")).toBeTruthy();
});

it("makes no code when your role can't be read", async () => {
  vi.spyOn(memberFunctions, "listMembersServerFn").mockRejectedValue(new Error("offline"));
  const create = minted();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(<QueryClientProvider client={client}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  await waitFor(() => expect(client.getQueryState(membersKey("ada"))?.status).toBe("error"));
  expect(create).not.toHaveBeenCalled();
});

it("makes no code for a tunnel plan whose token this tab no longer has", () => {
  saved.plan = { kind: "tunnel", zone: "zenploy.dev" };
  const create = minted();
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(create).not.toHaveBeenCalled();
  expect(screen.getByRole("status").textContent).toContain("Paste your Cloudflare token again");
});

it("makes a new code for as many servers as Options asks", async () => {
  const create = minted();
  progress();
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "Options" }));
  fireEvent.change(screen.getByLabelText("Servers"), { target: { value: "5" } });
  fireEvent.blur(screen.getByLabelText("Servers"));
  expect(await screen.findByText("Works for 5 servers, for 24 hours")).toBeTruthy();
  expect(create).toHaveBeenLastCalledWith({ data: { organizationSlug: "ada", servers: 5, resume: false } });
  fireEvent.change(screen.getByLabelText("Servers"), { target: { value: "101" } });
  fireEvent.blur(screen.getByLabelText("Servers"));
  expect(create).toHaveBeenCalledTimes(2);
});

it("keeps a copied code, and founds with public ports when no plan was chosen", async () => {
  minted();
  progress();
  const keep = vi.spyOn(installCodeFunctions, "keepInstallCodeServerFn").mockResolvedValue(undefined);
  Object.assign(navigator, { clipboard: { writeText: vi.fn().mockResolvedValue(undefined) } });
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  await screen.findByText(LINE, { exact: false });
  fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  await waitFor(() => expect(keep).toHaveBeenCalledWith({ data: { organizationSlug: "ada", id: code(1).id } }));
  expect([saved.plan, saved.order]).toEqual([{ kind: "public" }, ["mint", "plan"]]);
});

it("follows the server through its steps", async () => {
  minted();
  progress([{ connectedAt: "2026-10-23T10:00:00Z", claimedAt: "2026-10-23T10:01:00Z", joined: false, name: "web-1", failure: null }]);
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(await screen.findByText("Server connected")).toBeTruthy();
  expect(screen.getByText("Installing Ployz")).toBeTruthy();
  const starting = screen.getByText("Starting your cluster").closest("li");
  expect(starting?.querySelector('[data-slot="spinner"]')).not.toBeNull();
});

const failedAt = (failure: Partial<NonNullable<InstallCodeServer["failure"]>>) => ({
  connectedAt: "2026-10-23T10:00:00Z", claimedAt: null, joined: false, name: null,
  failure: { at: "2026-10-23T10:02:00Z", step: "install" as const, error: "Docker 26.1.5 is too old", blockers: [], fix: null, ...failure },
});

it("turns the step that failed into the error and the way out, with the fix line when the server names it", async () => {
  minted();
  progress([failedAt({
    error: "Ployz can't install on this Server until 2 problems are fixed:\n1. Docker 26.1.5 is too old\n2. Buildx 0.13.1 is too old",
    blockers: [{ code: "docker_too_old", message: "Docker 26.1.5 is too old" }, { code: "buildx_too_old", message: "Buildx 0.13.1 is too old" }],
    fix: "replace_docker",
  })]);
  const copy = vi.fn().mockResolvedValue(undefined);
  Object.assign(navigator, { clipboard: { writeText: copy } });
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  await screen.findByText("Run the command again on the server.");
  const installing = screen.getByText("Installing Ployz").closest("li");
  expect(installing?.querySelector('[data-slot="spinner"]')).toBeNull();
  expect(installing?.textContent).toContain("2 things to fix before this server can join");
  expect(installing?.textContent).not.toContain("until 2 problems are fixed");
  expect(installing?.textContent).toContain("Run the command again on the server.");
  expect(screen.getByText("Buildx 0.13.1 is too old")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Show more" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Copy command to replace Docker" }));
  await waitFor(() => expect(copy).toHaveBeenCalledWith(`${LINE} --replace-docker`));
});

it("expands a long error from a server that names no blockers", async () => {
  minted();
  progress([failedAt({ error: "Could not download bootstrap release checksums.\ncause: operation timed out" })]);
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "Show more" }));
  expect(screen.getByText("Installing Ployz").closest("li")?.querySelector("pre")?.textContent).toBe("Could not download bootstrap release checksums.\ncause: operation timed out");
});

it("makes one code per open when React runs effects twice", async () => {
  const create = minted();
  progress();
  render(<StrictMode><QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider></StrictMode>);
  await screen.findByText(LINE, { exact: false });
  expect(create).toHaveBeenCalledTimes(1);
});

it("offers no fix line for a failure without one, and no expand for a short one", async () => {
  minted();
  progress([failedAt({ step: "storage", error: "Could not download bootstrap release checksums." })]);
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  await screen.findByText("Run the command again on the server.");
  const starting = screen.getByText("Starting your cluster").closest("li");
  expect(starting?.textContent).toContain("Could not download bootstrap release checksums.");
  expect(screen.queryByRole("button", { name: /replace Docker/u })).toBeNull();
  expect(screen.queryByRole("button", { name: "Show more" })).toBeNull();
});

it("asks for the code a server is still running only when the card opens", async () => {
  const create = minted();
  progress();
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "Options" }));
  fireEvent.change(screen.getByLabelText("Servers"), { target: { value: "2" } });
  fireEvent.blur(screen.getByLabelText("Servers"));
  await screen.findByText("Works for 2 servers, for 24 hours");
  expect(create.mock.calls.map(([call]) => call.data)).toEqual([
    { organizationSlug: "ada", servers: 1, resume: true },
    { organizationSlug: "ada", servers: 2, resume: false },
  ]);
});

it("offers Approve for the server that waits, told apart from another with its name", async () => {
  minted();
  const claimed = { connectedAt: "2026-10-23T10:00:00Z", claimedAt: "2026-10-23T10:01:00Z", joined: false, name: "web-1", failure: null };
  progress([claimed, claimed], ["a011a011a011a011a011a011a011a011", "b022b022b022b022b022b022b022b022"]);
  waitingFor({ id: "c033c033c033c033c033c033c033c033", name: "web-1" }, { id: "a011a011a011a011a011a011a011a011", name: "web-1" });
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(await screen.findByText("Approve web-1")).toBeTruthy();
  expect(screen.getByText("Join code code-a011a011a011a011a011a011a011a011")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Approve" })).toBeTruthy();
});

/** Does to the page what Chrome's translate does: each text node is swapped for `<font><font>translated</font></font>`. */
function translate(root: HTMLElement) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const texts: Text[] = [];
  while (walker.nextNode()) texts.push(walker.currentNode as Text);
  for (const text of texts) {
    const outer = document.createElement("font");
    const inner = outer.appendChild(document.createElement("font"));
    inner.textContent = `es: ${text.data}`;
    text.replaceWith(outer);
  }
}

it("shows the line on a page the browser translated", async () => {
  tolerateForeignDom();
  progress();
  let answer!: () => void;
  vi.spyOn(installCodeFunctions, "mintInstallCodeServerFn").mockReturnValue(new Promise((settle) => { answer = () => settle(code(1)); }));
  const { container } = render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  translate(container);
  await act(async () => answer());
  expect(await screen.findByText(LINE, { exact: false })).toBeTruthy();
});

it("founds closed once Cloudflare checks out in its dialog, with the token held for the first server and the edited name saved", async () => {
  vi.spyOn(doorsFunctions, "listCloudflareZonesServerFn").mockResolvedValue({ zones: ["zenploy.dev"] });
  const check = vi.spyOn(doorsFunctions, "checkCloudflareServerFn").mockResolvedValue({ zone: "zenploy.dev" });
  const create = minted();
  progress();
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "Options" }));
  fireEvent.change(screen.getByLabelText("Cluster name"), { target: { value: "acme" } });
  fireEvent.blur(screen.getByLabelText("Cluster name"));
  fireEvent.click(screen.getByRole("button", { name: /Cloudflare Tunnel/u }));
  fireEvent.change(await screen.findByLabelText("Cloudflare API token"), { target: { value: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" } });
  fireEvent.click(screen.getByRole("button", { name: "Find zones" }));
  await screen.findByLabelText("Zone");
  fireEvent.click(screen.getByRole("button", { name: "Use Cloudflare Tunnel" }));
  await waitFor(() => expect(saved.plan).toEqual({ kind: "tunnel", zone: "zenploy.dev" }));
  expect(check).toHaveBeenCalledWith({ data: { organizationSlug: "ada", token: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", zone: "zenploy.dev" } });
  expect(readHeldCloudflare("ada")).toEqual({ kind: "waiting", token: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", zone: "zenploy.dev" });
  await screen.findByText(/Keep this tab open until your server joins/u);
  expect(screen.getByText(`${LINE} --ingress-closed`, { exact: false })).toBeTruthy();
  expect(create).toHaveBeenCalledTimes(2);
  expect(saved.order).toEqual(["mint", "plan", "mint"]);
  expect(rename).toHaveBeenCalledWith("acme");
});
