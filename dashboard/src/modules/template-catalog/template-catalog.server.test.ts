import { Effect } from "effect";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as catalog from "./template-catalog.server";

const readTemplateIndex = () => Effect.runPromise(catalog.readTemplateIndex());
const readTemplateSpec = (id: string, variant?: string) => Effect.runPromise(catalog.readTemplateSpec(id, variant));
const readCatalogTemplates = () => Effect.runPromise(catalog.readCatalogTemplates());
const failure = (id: string, variant?: string) => Effect.runPromise(Effect.flip(catalog.readTemplateSpec(id, variant)));

const URL_BASE = "https://templates.example.test/";

const entry = (id: string) => ({
  id, version: 2, name: id, description: `${id} template`, category: "database", icon: `icons/${id}.svg`,
});

const spec = (id: string, version = 2) => ({
  id, version, name: id, description: "", category: "database", icon: id,
  services: [{ key: id, source: { kind: "image", image: `${id}:1` }, env: {} }],
});

const json = JSON.stringify;

function serve(files: Record<string, string>) {
  const fetchMock = vi.fn(async (url: URL) => {
    const body = files[url.href.slice(URL_BASE.length)];
    return body === undefined ? new Response("not found", { status: 404 }) : new Response(body, { status: 200 });
  });
  vi.stubGlobal("fetch", fetchMock);
  return fetchMock;
}

describe("template-catalog.server", () => {
  beforeEach(() => {
    process.env["PLOYZ_TEMPLATES_URL"] = `${URL_BASE}index.json`;
  });
  afterEach(() => {
    delete process.env["PLOYZ_TEMPLATES_URL"];
    catalog.clearTemplateCatalogCache();
    vi.unstubAllGlobals();
  });

  it("ignores fields it doesn't know, hides a template requiring a feature it lacks or in a shape it can't read, and keeps the rest", async () => {
    serve({ "index.json": json({ templates: [
      { ...entry("postgres"), featured: true }, { ...entry("gated"), requires: ["auth-gate"] }, { id: "broken" }, entry("Not_A_Label"), { ...entry("zero"), version: 0 }, { ...entry("huge"), version: 4_294_967_296 },
    ] }) });
    expect((await readTemplateIndex()).map(({ id }) => id)).toEqual(["postgres"]);
  });

  it("fails with a person's message when the catalog can't be reached", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => { throw new TypeError("fetch failed"); }));
    await expect(readTemplateIndex()).rejects.toThrow("Can't reach the template catalog. Try again.");
    serve({});
    await expect(readTemplateSpec("postgres")).rejects.toThrow("Can't reach the template catalog. Try again.");
  });

  it("reads the version the index names, and refuses a spec that isn't it", async () => {
    serve({ "index.json": json({ templates: [entry("postgres")] }), "templates/postgres/2.json": json(spec("postgres")) });
    await expect(readTemplateSpec("postgres")).resolves.toMatchObject({ id: "postgres", version: 2 });
    serve({ "index.json": json({ templates: [entry("postgres")] }), "templates/postgres/2.json": json({ ...spec("postgres"), successPath: "/" }) });
    await expect(readTemplateSpec("postgres")).resolves.toMatchObject({ id: "postgres", successPath: "/" });
    serve({ "index.json": json({ templates: [entry("postgres")] }), "templates/postgres/2.json": json(spec("postgres", 1)) });
    await expect(readTemplateSpec("postgres")).rejects.toThrow("Can't reach the template catalog");
  });

  it("reads a variant from its own path and the default from the version's, hiding variants it can't install", async () => {
    const variants = [
      { id: "single", name: "Single", description: "One server" },
      { id: "gated", name: "Gated", description: "Needs a feature", requires: ["auth-gate"] },
      { id: "queue", name: "Queue", description: "With workers" },
    ];
    serve({
      "index.json": json({ templates: [
        { ...entry("n8n"), variants }, { ...entry("hidden"), variants: [{ ...variants[0], requires: ["auth-gate"] }, variants[2]] },
      ] }),
      "templates/n8n/2.json": json({ ...spec("n8n"), variant: "single" }),
      "templates/n8n/2/queue.json": json({ ...spec("n8n"), variant: "queue" }),
      "templates/n8n/2/gated.json": json({ ...spec("n8n"), variant: "single" }),
    });
    const index = await readTemplateIndex();
    expect(index.map(({ id, variants }) => [id, variants?.map((variant) => variant.id)])).toEqual([["n8n", ["single", "queue"]]]);
    await expect(readTemplateSpec("n8n")).resolves.toMatchObject({ variant: "single" });
    await expect(readTemplateSpec("n8n", "queue")).resolves.toMatchObject({ variant: "queue" });
    expect(catalog.catalogRefusal(await failure("n8n", "gated"))).toEqual({
      code: "not_found", message: "The n8n template has no gated variant.", details: { valid_children: ["single", "queue"] },
    });
  });

  it("refuses a variant spec that isn't the variant it asked for", async () => {
    serve({
      "index.json": json({ templates: [{ ...entry("n8n"), variants: [{ id: "single", name: "Single", description: "" }, { id: "queue", name: "Queue", description: "" }] }] }),
      "templates/n8n/2/queue.json": json({ ...spec("n8n"), variant: "single" }),
    });
    await expect(readTemplateSpec("n8n", "queue")).rejects.toThrow("Can't reach the template catalog");
  });

  it("names the templates there are for an unknown ID", async () => {
    serve({ "index.json": json({ templates: [entry("postgres"), entry("redis")] }) });
    expect(catalog.catalogRefusal(await failure("oracle"))).toEqual({
      code: "not_found", message: "There is no oracle template.", details: { valid_children: ["postgres", "redis"] },
    });
  });

  it("inlines an SVG icon and drops anything else", async () => {
    serve({
      "index.json": json({ templates: [entry("postgres"), entry("redis")] }),
      "icons/postgres.svg": "<svg viewBox=\"0 0 24 24\"></svg>",
      "icons/redis.svg": "<html>nope</html>",
    });
    const [postgres, redis] = await readCatalogTemplates();
    expect(postgres?.iconUrl).toMatch(/^data:image\/svg\+xml;base64,/);
    expect(redis?.iconUrl).toBeNull();
  });

  it("reuses the cached catalog within the TTL without re-fetching", async () => {
    const fetchMock = serve({
      "index.json": json({ templates: [entry("postgres")] }),
      "icons/postgres.svg": "<svg viewBox=\"0 0 24 24\"></svg>",
    });
    const first = await readCatalogTemplates();
    const calls = fetchMock.mock.calls.length;
    const second = await readCatalogTemplates();
    expect(second).toEqual(first);
    expect(fetchMock.mock.calls.length).toBe(calls);
  });
});
