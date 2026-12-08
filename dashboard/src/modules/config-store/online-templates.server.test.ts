import type { JsonValue, TemplateSpec } from "@ployz/sdk";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  findOnlineTemplate,
  readOnlineTemplates,
  resetOnlineTemplatesCacheForTest,
} from "./online-templates.server";

const TEST_URL = "https://templates.example.test/specs.json";

function makeSpec(id: string, version = "1.0.0"): TemplateSpec {
  return {
    schema: 1,
    id,
    name: id,
    category: "apps",
    icon: id,
    description: `${id} template`,
    appVersion: version,
    services: [{ key: "app", source: { kind: "image", image: `example/${id}:${version}` }, env: {} }],
  };
}

function jsonResponse(body: TemplateSpec[] | JsonValue, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

describe("online-templates.server", () => {
  const originalUrl = process.env["PLOYZ_TEMPLATES_URL"];

  beforeEach(() => {
    resetOnlineTemplatesCacheForTest();
    delete process.env["PLOYZ_TEMPLATES_URL"];
    vi.spyOn(console, "warn").mockImplementation(() => {});
  });

  afterEach(() => {
    if (originalUrl === undefined) {
      delete process.env["PLOYZ_TEMPLATES_URL"];
    } else {
      process.env["PLOYZ_TEMPLATES_URL"] = originalUrl;
    }
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("returns null during tests when PLOYZ_TEMPLATES_URL is unset", async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);

    await expect(readOnlineTemplates()).resolves.toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it.each(["off", "none", ""])("returns null when PLOYZ_TEMPLATES_URL=%s", async (value) => {
    process.env["PLOYZ_TEMPLATES_URL"] = value;
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);

    await expect(readOnlineTemplates()).resolves.toBeNull();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("caches fetched templates within TTL and finds a template by id", async () => {
    process.env["PLOYZ_TEMPLATES_URL"] = TEST_URL;
    const specs = [makeSpec("postgres", "17"), makeSpec("n8n", "2.0")];
    const fetchMock = vi.fn().mockResolvedValue(jsonResponse(specs));
    vi.stubGlobal("fetch", fetchMock);

    const first = await readOnlineTemplates();
    const second = await readOnlineTemplates();
    const found = await findOnlineTemplate("n8n");
    const missing = await findOnlineTemplate("unknown");

    expect(first).toEqual(specs);
    expect(second).toEqual(specs);
    expect(found).toEqual(specs[1]);
    expect(missing).toBeNull();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("serves stale immediately after TTL and refreshes in the background", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
    process.env["PLOYZ_TEMPLATES_URL"] = TEST_URL;

    const v1 = [makeSpec("n8n", "1.0.0")];
    const v2 = [makeSpec("n8n", "2.0.0")];
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(jsonResponse(v1))
      .mockResolvedValueOnce(jsonResponse(v2));
    vi.stubGlobal("fetch", fetchMock);

    await expect(readOnlineTemplates()).resolves.toEqual(v1);

    vi.advanceTimersByTime(5 * 60 * 1_000 + 1);
    const stale = await readOnlineTemplates();
    expect(stale).toEqual(v1);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    await vi.waitFor(async () => {
      await expect(readOnlineTemplates()).resolves.toEqual(v2);
    });
  });

  it("falls back to null when offline on cold cache and keeps stale value on refresh failure", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
    process.env["PLOYZ_TEMPLATES_URL"] = TEST_URL;

    const fetchMock = vi.fn().mockRejectedValueOnce(new Error("network down"));
    vi.stubGlobal("fetch", fetchMock);

    await expect(readOnlineTemplates()).resolves.toBeNull();

    const v1 = [makeSpec("redis", "7.4")];
    fetchMock.mockResolvedValueOnce(jsonResponse(v1));
    await expect(readOnlineTemplates()).resolves.toEqual(v1);

    vi.advanceTimersByTime(5 * 60 * 1_000 + 1);
    fetchMock.mockRejectedValueOnce(new Error("timeout"));
    await expect(readOnlineTemplates()).resolves.toEqual(v1);
    await Promise.resolve();
    await expect(readOnlineTemplates()).resolves.toEqual(v1);
  });

  it("falls back to null on invalid JSON or invalid spec schema", async () => {
    process.env["PLOYZ_TEMPLATES_URL"] = TEST_URL;
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(new Response("not json", { status: 200 }))
      .mockResolvedValueOnce(jsonResponse([{ schema: 2, id: "bad" }]))
      .mockResolvedValueOnce(jsonResponse({ not: "an array" }));
    vi.stubGlobal("fetch", fetchMock);

    await expect(readOnlineTemplates()).resolves.toBeNull();
    await expect(readOnlineTemplates()).resolves.toBeNull();
    await expect(readOnlineTemplates()).resolves.toBeNull();
  });
});
