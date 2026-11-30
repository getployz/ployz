// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { tolerateForeignDom } from "#/lib/foreign-dom";
import { asTestDouble } from "#/lib/test-double";
import type { ClusterNameControl } from "#/modules/cluster-name/cluster-name.hooks";
import * as doorsFunctions from "#/modules/ingress/doors.functions";
import * as enrollmentFunctions from "#/modules/machines/enrollment.functions";
import * as memberFunctions from "#/modules/organization/members.functions";
import { membersKey, ROLE_CHECKING, ROLE_UNCHECKED } from "#/modules/organization/members.queries";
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

const line = () => ({
  token: "pmet_first", expiresAt: "2026-10-24T10:00:00Z", ingressClosed: saved.plan?.kind === "tunnel", cloudOrigin: "https://ployz.dev", ployzVersion: "1.2.3",
});
const minted = () => vi.spyOn(enrollmentFunctions, "mintMachineEnrollmentServerFn").mockImplementation(() => {
  saved.order.push("mint");
  return Promise.resolve(line());
});
const SHOWN_ONCE = "Shown once. Works for one server, for 24 hours.";

it("offers the install command only once your role allows it", async () => {
  let resolve!: (members: Awaited<ReturnType<typeof memberFunctions.listMembersServerFn>>) => void;
  vi.spyOn(memberFunctions, "listMembersServerFn").mockReturnValue(new Promise((settle) => { resolve = settle; }));
  render(<QueryClientProvider client={new QueryClient()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  const get = screen.getByRole("button", { name: "Get install command" });
  expect(get).toHaveProperty("disabled", true);
  expect(get.getAttribute("title")).toBe(ROLE_CHECKING);
  expect(screen.queryByText("Only an owner or admin can add servers.")).toBeNull();
  await act(async () => resolve({ members: [{ you: true, role: "owner", name: "Ada", email: "ada@example.com", joined_at: "2026-10-01T00:00:00Z" }], invites: [], mail: false, support: false }));
  await waitFor(() => expect(get).toHaveProperty("disabled", false));
});

it("keeps the install command closed when your role can't be read", async () => {
  vi.spyOn(memberFunctions, "listMembersServerFn").mockRejectedValue(new Error("offline"));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(<QueryClientProvider client={client}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  await waitFor(() => expect(client.getQueryState(membersKey("ada"))?.status).toBe("error"));
  expect(screen.getByRole("button", { name: "Get install command" })).toHaveProperty("disabled", true);
  expect(screen.getByRole("button", { name: "Get install command" }).getAttribute("title")).toBe(ROLE_UNCHECKED);
  expect(screen.queryByText("Only an owner or admin can add servers.")).toBeNull();
});

it("offers the install command on a support visit, as Cloud does", () => {
  const client = new QueryClient();
  client.setQueryData(membersKey("ada"), { members: [], invites: [], mail: false, support: true });
  render(<QueryClientProvider client={client}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(screen.getByRole("button", { name: "Get install command" })).toHaveProperty("disabled", false);
});

it("makes one Server's token, as ployz server add --command does", async () => {
  const create = minted();
  const client = new QueryClient();
  client.setQueryData(membersKey("ada"), { members: [], invites: [], mail: false, support: true });
  render(<QueryClientProvider client={client}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Get install command" }));
  await screen.findByText(SHOWN_ONCE);
  expect(create).toHaveBeenCalledWith({ data: { organizationSlug: "ada" } });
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

it("gets the install command on a page the browser translated", async () => {
  tolerateForeignDom();
  let answer!: () => void;
  vi.spyOn(enrollmentFunctions, "mintMachineEnrollmentServerFn").mockReturnValue(new Promise((settle) => { answer = () => settle(line()); }));
  const { container } = render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  translate(container);
  const get = screen.getByRole("button", { name: "es: Get install command" });
  fireEvent.click(get);
  await waitFor(() => expect(get.querySelector('[data-slot="spinner"]')).not.toBeNull());
  await act(async () => answer());
  expect(await screen.findByText(SHOWN_ONCE)).toBeTruthy();
});

it("founds with public ports when no plan was chosen, saving it before the line exists", async () => {
  const create = minted();
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(screen.queryByLabelText("Cluster name")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Get install command" }));
  await screen.findByText(SHOWN_ONCE);
  expect(create).toHaveBeenCalledOnce();
  expect([saved.plan, saved.order]).toEqual([{ kind: "public" }, ["plan", "mint"]]);
  expect(rename).not.toHaveBeenCalled();
  expect(readHeldCloudflare("ada")).toBeUndefined();
});

it("holds the install command for a tunnel plan whose token this tab no longer has", () => {
  saved.plan = { kind: "tunnel", zone: "zenploy.dev" };
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  expect(screen.getByRole("button", { name: "Get install command" })).toHaveProperty("disabled", true);
  expect(screen.getByRole("status").textContent).toContain("Paste your Cloudflare token again");
});

it("founds closed once Cloudflare checks out in its dialog, with the token held for the first server and the edited name saved", async () => {
  vi.spyOn(doorsFunctions, "listCloudflareZonesServerFn").mockResolvedValue({ zones: ["zenploy.dev"] });
  const check = vi.spyOn(doorsFunctions, "checkCloudflareServerFn").mockResolvedValue({ zone: "zenploy.dev" });
  const create = minted();
  render(<QueryClientProvider client={owner()}><FirstRunCard organizationSlug="ada" cluster={cluster} /></QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Cluster name and web traffic" }));
  fireEvent.change(screen.getByLabelText("Cluster name"), { target: { value: "acme" } });
  fireEvent.click(screen.getByRole("button", { name: /Cloudflare Tunnel/u }));
  fireEvent.change(await screen.findByLabelText("Cloudflare API token"), { target: { value: "cf-token" } });
  fireEvent.click(screen.getByRole("button", { name: "Find zones" }));
  await screen.findByLabelText("Zone");
  fireEvent.click(screen.getByRole("button", { name: "Use Cloudflare Tunnel" }));
  await waitFor(() => expect(saved.plan).toEqual({ kind: "tunnel", zone: "zenploy.dev" }));
  expect(check).toHaveBeenCalledWith({ data: { organizationSlug: "ada", token: "cf-token", zone: "zenploy.dev" } });
  expect(readHeldCloudflare("ada")).toEqual({ kind: "waiting", token: "cf-token", zone: "zenploy.dev" });
  fireEvent.click(screen.getByRole("button", { name: "Get install command" }));
  await screen.findByText(/Keep this tab open until your server joins/u);
  expect(create).toHaveBeenCalledOnce();
  expect(saved.order).toEqual(["plan", "mint"]);
  expect(rename).toHaveBeenCalledWith("acme");
});
