import type { JsonValue } from "@ployz/sdk";
import type { Machine } from "@ployz/sdk/browser";
import { afterEach, describe, expect, it, vi } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { Fleet } from "#/modules/live-cluster/live-cluster";
import * as functions from "./registry-logins.functions";
import { type LoginInput, RegistryUnknown, saveLogin } from "./save-login";

const TOKEN = "ghp_never-in-the-clear";
const login = (over: Partial<LoginInput> = {}): LoginInput => ({ registry: "ghcr.io", username: "octo", token: TOKEN, notOnPloyz: false, ...over });

/** One Server, everything this browser sends it, and everything it sends Cloud. */
function servers({ refuses }: { refuses?: object } = {}) {
  const sent: object[] = [];
  const cloud = vi.spyOn(functions, "maySaveLoginServerFn").mockResolvedValue(true);
  const machine = asTestDouble<Machine>()({
    call: async (command: string, payload?: JsonValue) => {
      sent.push({ command, payload });
      if (refuses !== undefined) throw Object.assign(new Error("refused"), refuses);
      return {};
    },
  });
  const cluster = Buffer.alloc(32, 9).toString("base64");
  return { sent, cloud, fleet: new Fleet([{ id: "1".repeat(32), name: "web-1", region: null, machine, problem: null }], cluster) };
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("saving a registry login", () => {
  it("sends the token to a Server sealed, and sends Cloud nothing of the login", async () => {
    const { fleet, sent, cloud } = servers();
    expect(await saveLogin("ada", fleet, login({ registry: "https://GHCR.io/" }))).toBe("ghcr.io");
    expect(sent).toEqual([{ command: "set_registry_login", payload: { change: { save: { host: "ghcr.io", sealed: expect.any(String) } }, not_on_ployz: false } }]);
    const wire = JSON.stringify(sent);
    for (const clear of [TOKEN, "octo", Buffer.from(TOKEN).toString("base64")]) expect(wire).not.toContain(clear);
    expect(cloud.mock.calls).toEqual([[{ data: { organizationSlug: "ada" } }]]);
  });

  it("sends nothing for an unknown registry until the person says it doesn't run on Ployz", async () => {
    const { fleet, sent, cloud } = servers();
    for (const registry of ["registry.acme.com", "ghcr.io.acme.com"]) {
      await expect(saveLogin("ada", fleet, login({ registry }))).rejects.toBeInstanceOf(RegistryUnknown);
    }
    expect(sent).toEqual([]);
    expect(cloud).not.toHaveBeenCalled();
    await saveLogin("ada", fleet, login({ registry: "registry.acme.com", notOnPloyz: true }));
    expect(sent).toMatchObject([{ payload: { change: { save: { host: "registry.acme.com" } }, not_on_ployz: true } }]);
  });

  it("sends nothing for someone Cloud says may not operate Servers", async () => {
    const { fleet, sent, cloud } = servers();
    cloud.mockRejectedValue(new Error("Only an owner or admin of this Organization can do this."));
    await expect(saveLogin("ada", fleet, login())).rejects.toThrow("Only an owner or admin");
    expect(sent).toEqual([]);
  });

  it.each([
    ["the Servers too old to read a login", { code: "unsupported", message: "no", details: { servers: ["db-1", "db-2"] } }, "Upgrade db-1, db-2 first, then save again."],
    ["the Server asked, when it's the old one", { code: "unsupported", message: "no", details: null }, "Upgrade web-1 first, then save again."],
    ["a Server that is off", { code: "unavailable", message: "no", details: { servers: ["db-1"] } }, "db-1 didn't answer. Start or remove it, then save again."],
  ])("names %s", async (_, refuses, message) => {
    await expect(saveLogin("ada", servers({ refuses }).fleet, login())).rejects.toThrow(message);
  });
});
