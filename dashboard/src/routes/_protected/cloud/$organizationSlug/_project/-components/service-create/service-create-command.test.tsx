// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, createRootRoute, createRoute, createRouter, RouterProvider } from "@tanstack/react-router";
import type { ConfigCommand, ConfigWritten, TemplateSpec } from "@ployz/sdk";
import { toast } from "sonner";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as scopes from "#/collections/use-collection-scope";
import * as github from "#/modules/github/github.collection";
import * as regionHooks from "#/modules/machines/server-regions.hooks";
import { sealingQueryOptions } from "#/modules/sealing/sealing.queries";
import type { StoreWriteResult } from "#/modules/config-store/store.contract";
import * as functions from "#/modules/config-store/store.functions";
import * as catalog from "#/modules/template-catalog/template-catalog.functions";
import { showRefusalInline, useStoreWriter } from "#/modules/config-store/store-write";
import * as creators from "./useServiceCreator";
import * as installer from "./use-install-template";
import { ServiceCreateCommand } from "./service-create-command";

// SAFETY: the command reads only the names and the Environment id of a written project.
const projectWritten = { written: "project", project: { name: "brave-otter" }, environment: { id: "env", name: "production" } } as ConfigWritten;
type Answer = () => Promise<StoreWriteResult>;
const saved: Answer = async () => ({ ok: true, value: projectWritten });
const refused: Answer = async () => ({ ok: false, refusal: { code: "conflict", message: "postgres is taken.", details: null } });

const POSTGRES_TEMPLATE: TemplateSpec = {
  id: "postgres",
  version: 1,
  name: "PostgreSQL",
  description: "PostgreSQL database with persistent volume.",
  category: "database",
  icon: "postgres",
  services: [{ key: "postgres", source: { kind: "image", image: "postgres:18" }, env: {} }],
};

const N8N_TEMPLATE: TemplateSpec = {
  id: "n8n",
  version: 1,
  appVersion: "1.123",
  name: "n8n",
  description: "Workflow automation backed by PostgreSQL.",
  category: "automation",
  icon: "n8n",
  inputs: [{ key: "TIMEZONE", label: "Timezone", kind: "string", required: false }],
  services: [
    { key: "n8n", source: { kind: "image", image: "docker.io/n8nio/n8n:1.123.32" }, public: { port: 5678 }, env: {} },
    { key: "postgres", source: { kind: "image", image: "postgres:18" }, env: {} },
  ],
  groups: [{ name: "n8n", members: ["n8n", "postgres"] }],
};

const REQUIRED_SECRET_TEMPLATE: TemplateSpec = {
  id: "custom-app",
  version: 1,
  name: "Custom App",
  description: "Requires an API token before staging.",
  category: "app",
  icon: "custom-app",
  inputs: [{ key: "API_TOKEN", label: "API token", kind: "secret", required: true }],
  services: [{ key: "app", source: { kind: "image", image: "nginx:alpine" }, public: { port: 80 }, env: {} }],
};

function deferred() {
  let settle!: (answer: Answer) => void;
  const answer = new Promise<Answer>((resolve) => { settle = resolve; });
  return { answer: () => answer.then((next) => next()), settle };
}

/** /new over the real Store writer, with the Store's answers to `create_project` and to the template's Batch. */
function setup({
  project,
  database,
  servers = { settled: true, resolveRegion: async () => null },
  sealingState = "ready",
  templates = [N8N_TEMPLATE, POSTGRES_TEMPLATE, REQUIRED_SECRET_TEMPLATE],
  templateId,
  panel = "template",
  projects = [],
}: {
  project: Answer;
  database: Answer;
  servers?: ReturnType<typeof regionHooks.useNewEnvironmentRegion>;
  sealingState?: "ready" | "no_server";
  templates?: TemplateSpec[];
  templateId?: string;
  panel?: "template" | "database";
  projects?: string[];
}) {
  const queryClient = new QueryClient();
  const scope = { queryClient, sessionId: "session", userId: "user" };
  queryClient.setQueryData(
    sealingQueryOptions("acme").queryKey,
    sealingState === "ready"
      ? { organizationId: "org", sealing: { state: "ready", publicKey: "key" } }
      : { organizationId: "org", sealing: { state: "no_server" } },
  );
  vi.spyOn(scopes, "useCollectionScope").mockReturnValue(scope);
  vi.spyOn(github, "preloadGithubRepos").mockImplementation(() => {});
  vi.spyOn(regionHooks, "useNewEnvironmentRegion").mockReturnValue(servers);
  vi.spyOn(catalog, "readCatalogTemplatesServerFn").mockResolvedValue({
    ok: true,
    value: templates.map((template) => ({
      id: template.id ?? template.name, version: template.version ?? 1, name: template.name,
      description: template.description, kind: template.kind, category: template.category, icon: `icons/${template.icon}.svg`,
      appVersion: template.appVersion, iconUrl: null,
    })),
  });
  vi.spyOn(catalog, "readTemplateSpecServerFn").mockImplementation(async ({ data }) => {
    const template = templates.find(({ id }) => id === data.id);
    return template ? { ok: true, value: template } : { ok: false, message: `There is no ${data.id} template.` };
  });
  vi.spyOn(functions, "readStoreViewServerFn").mockResolvedValue({ ok: true, value: { view: "projects", projects: projects.map((name) =>
    ({ id: name, name, default_environment: "production", environments: ["production"], created_at: null, active_at: null })) } } as never);
  const sent: ConfigCommand["command"][] = [];
  const commands: ConfigCommand[] = [];
  vi.spyOn(functions, "writeStoreServerFn").mockImplementation(async ({ data }) => {
    sent.push(data.command.command);
    commands.push(data.command);
    return data.command.command === "create_project" ? project() : database();
  });
  vi.spyOn(creators, "useCreateStoreService").mockReturnValue(vi.fn());
  const installSpy = vi.fn();
  vi.spyOn(installer, "useInstallTemplate").mockImplementation((organizationSlug) => {
    const writer = useStoreWriter(organizationSlug);
    return async (options) => {
      installSpy(options);
      const batch: ConfigCommand = {
        command: "batch",
        environment: options.target.store,
        commands: [
          {
            command: "create_service",
            id: "0-0-0-0-db",
            environment: options.target.store,
            name: options.template.id ?? "svc",
            image: "postgres:18",
          },
        ],
      };
      const batchWrite = writer.commit(batch);
      if (options.showRefusalInline) showRefusalInline(batchWrite);
      return {
        service: { id: "0-0-0-0-db" },
        grouped: (options.template.groups?.length ?? 0) > 0,
        persisted: batchWrite,
      };
    };
  });
  const toastError = vi.spyOn(toast, "error");

  const root = createRootRoute();
  const page = (path: string, component: () => React.ReactNode = () => null) =>
    createRoute({ getParentRoute: () => root, path, component });
  const router = createRouter({
    routeTree: root.addChildren([
      page("/cloud/$organizationSlug/new", () => <ServiceCreateCommand organizationSlug="acme" initialPanel={panel} intent={templateId === undefined ? undefined : { kind: "template", template: templateId }} />),
      page("/cloud/$organizationSlug/~/servers"),
      page("/cloud/$organizationSlug/$projectSlug/$environmentSlug"),
      page("/cloud/$organizationSlug/$projectSlug/$environmentSlug/services/$serviceId"),
    ]),
    history: createMemoryHistory({ initialEntries: ["/cloud/acme/new"] }),
  });
  render(<QueryClientProvider client={queryClient}><RouterProvider router={router} /></QueryClientProvider>);
  const choosePostgres = async () => act(async () => fireEvent.click(await screen.findByRole("option", { name: /^PostgreSQL/ })));
  return { router, sent, commands, toastError, choosePostgres, installSpy };
}

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  Element.prototype.scrollIntoView ??= () => {};
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each([
  ["refused", refused, "postgres is taken."],
  ["unreachable", async () => { throw new TypeError("Failed to fetch"); }, "Couldn't reach Ployz Cloud. Check your connection and try again."],
] satisfies [string, Answer, string][])("a new project whose template is %s opens the project with one toast saying only the template is missing", async (_, database, reason) => {
  const { router, sent, toastError, choosePostgres } = setup({ project: saved, database });

  await choosePostgres();

  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/brave-otter/production"));
  await waitFor(() => expect(toastError).toHaveBeenCalled());
  expect(toastError.mock.calls).toEqual([
    ["brave-otter was created, but its template wasn’t added. Add it from the canvas.", { description: reason }],
  ]);
  expect(screen.queryByText("Couldn’t create project")).toBeNull();
  expect(sent).toEqual(["create_project", "batch"]);
});

it("a new project whose template fails because the session ended leaves the writer's Sign in toast alone", async () => {
  const { router, toastError, choosePostgres } = setup({
    project: saved,
    database: async () => { throw { _tag: "PublicError", code: "UNAUTHORIZED", message: "Signed out" }; },
  });

  await choosePostgres();

  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/brave-otter/production"));
  await waitFor(() => expect(toastError).toHaveBeenCalled());
  expect(toastError.mock.calls.map(([message]) => message)).toEqual(["You're signed out. Nothing was saved."]);
});

it("someone who left /new while the template saved stays where they went when it fails", async () => {
  const database = deferred();
  const { router, sent, toastError, choosePostgres } = setup({ project: saved, database: database.answer });

  await choosePostgres();
  await waitFor(() => expect(sent).toEqual(["create_project", "batch"]));
  await act(() => router.navigate({ to: "/cloud/$organizationSlug/~/servers", params: { organizationSlug: "acme" } }));
  await act(async () => database.settle(refused));

  await waitFor(() => expect(toastError).toHaveBeenCalledTimes(1));
  expect(toastError.mock.calls[0]?.[0]).toBe("brave-otter was created, but its template wasn’t added. Add it from the canvas.");
  expect(router.state.location.pathname).toBe("/cloud/acme/~/servers");
});

it("someone who left /new while the template saved stays where they went when it saves", async () => {
  const database = deferred();
  const { router, sent, toastError, choosePostgres } = setup({ project: saved, database: database.answer });

  await choosePostgres();
  await waitFor(() => expect(sent).toEqual(["create_project", "batch"]));
  await act(() => router.navigate({ to: "/cloud/$organizationSlug/~/servers", params: { organizationSlug: "acme" } }));
  await act(async () => database.settle(saved));

  expect(router.state.location.pathname).toBe("/cloud/acme/~/servers");
  expect(toastError).not.toHaveBeenCalled();
});

it.each([
  ["database", /^PostgreSQL/, /^n8n/],
  ["template", /^n8n/, /^PostgreSQL/],
] as const)("the %s list leaves out the other kind, and a template without a kind is a template", async (panel, shown, hidden) => {
  setup({ project: saved, database: saved, panel, templates: [N8N_TEMPLATE, { ...POSTGRES_TEMPLATE, kind: "database" }] });

  expect(await screen.findByRole("option", { name: shown })).toBeTruthy();
  expect(screen.queryByRole("option", { name: hidden })).toBeNull();
});

it("a new project with a single-service template opens the service", async () => {
  const { router, toastError, choosePostgres } = setup({ project: saved, database: saved });

  await choosePostgres();

  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/brave-otter/production/services/0-0-0-0-db"));
  expect(toastError).not.toHaveBeenCalled();
});

it("a new project with a grouped multi-service template opens the environment canvas", async () => {
  const { router, toastError } = setup({ project: saved, database: saved });

  await act(async () => fireEvent.click(await screen.findByRole("option", { name: /n8n/ })));

  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/brave-otter/production"));
  expect(toastError).not.toHaveBeenCalled();
});

it("a new project whose own write fails stays put and says the project wasn't created", async () => {
  const { router, sent, choosePostgres } = setup({ project: refused, database: saved });

  await choosePostgres();

  expect(await screen.findByText("Couldn’t create project")).toBeTruthy();
  expect(router.state.location.pathname).toBe("/cloud/acme/new");
  expect(sent).toEqual(["create_project"]);
});

it("starts a new project's Environment in the region of the Cluster's first Server", async () => {
  const { commands, choosePostgres } = setup({ project: saved, database: saved, servers: { settled: true, resolveRegion: async () => "fsn" } });

  await choosePostgres();

  await waitFor(() => expect(commands[0]).toMatchObject({ command: "create_project", region: "fsn" }));
});

it("numbers a new project's random name past a Project that has it", async () => {
  vi.spyOn(Math, "random").mockReturnValue(0);
  const { commands, choosePostgres } = setup({ project: saved, database: saved, projects: ["able-albatross"] });

  await choosePostgres();

  await waitFor(() => expect(commands[0]).toMatchObject({ command: "create_project", name: "able-albatross-2" }));
});

it("sends no region for a Cluster that pins none, rather than guess one", async () => {
  const { commands, choosePostgres } = setup({ project: saved, database: saved });

  await choosePostgres();

  await waitFor(() => expect(commands).toHaveLength(2));
  expect(commands[0]).not.toHaveProperty("region");
});

it("holds the picker until the Servers are read, so a new project isn't made without its region", async () => {
  const { sent } = setup({ project: saved, database: saved, servers: { settled: false, resolveRegion: async () => null } });

  const postgres = await screen.findByRole("option", { name: /^PostgreSQL/ });
  expect(postgres.getAttribute("aria-disabled")).toBe("true");
  await act(async () => fireEvent.click(postgres));
  expect(sent).toEqual([]);
});

it("stages a template before the Organization has a Server", async () => {
  const { router, toastError } = setup({ project: saved, database: saved, sealingState: "no_server" });

  await act(async () => fireEvent.click(await screen.findByRole("option", { name: /n8n/ })));

  await waitFor(() => expect(router.state.location.pathname).toBe("/cloud/acme/brave-otter/production"));
  expect(toastError).not.toHaveBeenCalled();
});

it("opens the Configure form when clicking Customize or selecting a template with a required un-defaulted input", async () => {
  const { installSpy, sent } = setup({ project: saved, database: saved });

  // Clicking Customize on n8n opens the Configure form instead of 1-click staging.
  await act(async () => fireEvent.click(await screen.findByRole("button", { name: "Customize n8n" })));
  expect(await screen.findByText("Configure n8n")).toBeTruthy();
  expect(sent).toEqual([]);

  // Back returns to the template list.
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Back to templates" })));

  // Clicking a template with a required un-defaulted secret input opens the Configure form automatically.
  await act(async () => fireEvent.click(await screen.findByRole("option", { name: /Custom App/ })));
  expect(await screen.findByText("Configure Custom App")).toBeTruthy();

  // Submitting without the required secret shows an inline error.
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Stage template" })));
  expect(await screen.findByText("API token is required.")).toBeTruthy();
  expect(installSpy).not.toHaveBeenCalled();

  // Filling the secret submits it under secretInputs (never plain inputs).
  fireEvent.change(screen.getByLabelText(/API token/), { target: { value: "super-secret-token" } });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Stage template" })));

  await waitFor(() => expect(installSpy).toHaveBeenCalledTimes(1));
  expect(installSpy.mock.calls[0]?.[0]).toMatchObject({
    inputs: {},
    secretInputs: { API_TOKEN: "super-secret-token" },
  });
});

it("pressing Enter on a focused Customize button does not trigger cmdk selection of the highlighted template", async () => {
  const { installSpy, sent } = setup({ project: saved, database: saved });

  const customizePostgres = await screen.findByRole("button", { name: "Customize PostgreSQL" });
  customizePostgres.focus();
  await act(async () => {
    fireEvent.keyDown(customizePostgres, { key: "Enter" });
    fireEvent.click(customizePostgres);
  });

  expect(await screen.findByText("Configure PostgreSQL")).toBeTruthy();
  expect(installSpy).not.toHaveBeenCalled();
  expect(sent).toEqual([]);
});

it("a link to a template opens its Configure form, and Back leaves the picker open", async () => {
  const { sent } = setup({ project: saved, database: saved, templateId: "n8n" });

  expect(await screen.findByText("Configure n8n")).toBeTruthy();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Back to templates" })));
  expect(await screen.findByRole("option", { name: /^n8n/ })).toBeTruthy();
  expect(screen.queryByText("Configure n8n")).toBeNull();
  expect(sent).toEqual([]);
});

it("a link to a template that doesn't exist opens the template picker", async () => {
  setup({ project: saved, database: saved, templateId: "nope" });

  expect(await screen.findByRole("option", { name: /n8n/ })).toBeTruthy();
  expect(screen.queryByText(/^Configure/)).toBeNull();
});
