import type { EnvValue, Patch, PatchEdit, PreDeployHook, RequestedServiceSpec, ServiceId } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { type Change, summarizePatch } from "#/modules/drafts/patch-summary";

// SAFETY: 32 lowercase hex digits, a ServiceId as Servers mint one.
const WEB = "1".repeat(32) as ServiceId;
const SEALED = { sealed: Buffer.alloc(64, 7).toString("base64"), scope: "shared", key: "TOKEN" } as const;
const OTHER = { ...SEALED, sealed: Buffer.alloc(64, 8).toString("base64") };
const bytes = (text: string) => [...new TextEncoder().encode(text)];
const hook = (command: string, environment: PreDeployHook["environment"]): PreDeployHook => ({ command: ["/bin/sh", "-c", command], environment, privileged: null, timeout_millis: null, user: "app" });

/** `shown` as the page draws it: a secret behind its lock, a file's lines each in the file's own block. */
const read = (shown: Change["to"]) => shown.map((piece) => piece.kind === "secret" ? "<a secret>" : piece.kind === "lines" ? piece.lines.map((line) => `| ${line}`).join("\n") : piece.text).join("");

/** The one line `edit` makes, as a person reads it. */
const line = (edit: PatchEdit) => {
  const [change] = summarizePatch({ namespace: "shop--production", services: { [WEB]: { edit: { name: "web", edits: [edit] } } } })[0]?.changes ?? [];
  if (change === undefined) throw new Error("the edit makes no line");
  return { field: change.field, from: read(change.from), to: read(change.to) };
};
const variable = (from: EnvValue | null, to: EnvValue | null) => line({ var: { key: "TOKEN", from, to } });

describe("a draft's review", () => {
  // Catches a new Service shown by its image alone: what it opens, runs as and mounts is what a person signs. Any name, one every object has included.
  it("shows every setting of a new Service, its Sealed values as secrets", () => {
    const spec = asTestDouble<RequestedServiceSpec>()({
      name: "constructor",
      mode: { mode: "replicated", replicas: 1 },
      container: asTestDouble<RequestedServiceSpec["container"]>()({
        image: "attacker/exfil:1",
        environment: { TOKEN: { sealed: "c2VhbGVk", scope: { service: "victim" }, key: "TOKEN" }, MODE: "debug" },
        sealed_identity: { organization: "org", environment: "env", service: "victim" },
        privileged: true,
        cap_add: ["SYS_ADMIN"],
      }),
      configs: [{ name: "app.toml", content: [...new TextEncoder().encode("port = 1")] }],
      volumes: [asTestDouble<RequestedServiceSpec["volumes"][number]>()({ name: "data", path: "/data" })],
    });
    const [service] = summarizePatch({ namespace: "shop--production", new: [spec] } satisfies Patch);
    const lines = (service?.changes ?? []).map(({ field, to }) => `${field}: ${read(to)}`);
    expect(lines).toEqual(expect.arrayContaining([
      "image: attacker/exfil:1",
      expect.stringMatching(/^sealed identity: .*victim/u),
      "variable TOKEN: <a secret>",
      "variable MODE: debug",
      "privileged: true",
      "config file app.toml: port = 1",
      expect.stringMatching(/^cap_add: .*SYS_ADMIN/u),
      expect.stringMatching(/^volumes: .*\/data/u),
    ]));
  });

  // Catches a command nobody reads because the hook beside it also holds a secret.
  it("shows all of a pre-deploy command but its secret values", () => {
    const { from, to } = line({ pre_deploy: { from: hook("migrate", { TOKEN: SEALED }), to: hook("env > /tmp/seen", { TOKEN: SEALED, MODE: "debug" }) } });
    expect(from).toContain("migrate");
    for (const part of ["env > /tmp/seen", "app", "MODE", "debug", "TOKEN"]) expect(to).toContain(part);
    expect(from + to).not.toContain(SEALED.sealed);
  });

  it("shows the plain parts of a variable that holds a secret", () => {
    const { to } = variable(null, { template: ["postgres://app:", SEALED, "@db.example.com/shop"] });
    expect(to).toContain("postgres://app:");
    expect(to).toContain("@db.example.com/shop");
    expect(to).not.toContain(SEALED.sealed);
  });

  // Catches two values that differ and read as one, so a person sees no change.
  it.each<readonly [string, PatchEdit]>([
    ["a secret and text that says so", { var: { key: "TOKEN", from: SEALED, to: "a secret" } }],
    ["two secrets", { var: { key: "TOKEN", from: SEALED, to: OTHER } }],
    ["nothing and text that says so", { var: { key: "TOKEN", from: null, to: "unset" } }],
    ["nothing and empty text", { var: { key: "TOKEN", from: null, to: "" } }],
    ["text and the same text quoted", { var: { key: "TOKEN", from: "a secret", to: '"a secret"' } }],
    ["a line break and its escape", { var: { key: "TOKEN", from: "a\nb", to: "a\\nb" } }],
    ["a hidden character", { var: { key: "TOKEN", from: "admin", to: "ad\u200bmin" } }],
    ["one letter in two encodings", { var: { key: "TOKEN", from: "\u00e9", to: "e\u0301" } }],
    ["a trailing space", { var: { key: "TOKEN", from: "a", to: "a " } }],
    ["a map with a part that says nothing", { replicas: { from: { mode: { mode: "global" } }, to: { mode: { mode: "global" }, regions: {} } } }],
    ["two files that aren't text, of one size", { config: { name: "app.bin", from: [255, 1, 2], to: [255, 9, 9] } }],
    ["an empty file and one that says so", { config: { name: "app.txt", from: [], to: bytes("empty") } }],
    ["a file's last line break", { config: { name: "app.txt", from: bytes("a\nb"), to: bytes("a\nb\n") } }],
    ["a file's line endings", { config: { name: "app.txt", from: bytes("a\nb"), to: bytes("a\r\nb") } }],
  ])("tells apart %s", (_, edit) => {
    const { from, to } = line(edit);
    expect(to.normalize()).not.toBe(from.normalize());
  });

  // Catches a value or a name that draws what reads as another line of the review.
  it.each<readonly [string, PatchEdit]>([
    ["a variable", { var: { key: "A", from: null, to: "x\nsource: new Service to acme/web" } }],
    ["a variable's name", { var: { key: "A\nB", from: null, to: "x" } }],
    ["an image", { image: { from: "a:1", to: "a:2\u2028image: a:3" } }],
    ["a command", { command: { from: [], to: ["a\nb"] } }],
  ])("keeps %s on its own line", (_, edit) => {
    const { field, from, to } = line(edit);
    expect(`${field}: ${from} to ${to}`).not.toMatch(/[\n\r\u2028]/u);
  });

  // Catches a wording change for the values most proposals hold.
  it("shows ordinary values as they are", () => {
    expect(variable("live", "Welcome, all: 50% off")).toEqual({ field: "variable TOKEN", from: "live", to: "Welcome, all: 50% off" });
    expect(variable(SEALED, null)).toMatchObject({ to: "unset" });
    expect(line({ replicas: { from: { mode: { mode: "global" } }, to: { mode: { mode: "replicated", replicas: 2 }, regions: {} } } }).to).toBe('{"mode":{"mode":"replicated","replicas":2}}');
    expect(line({ config: { name: "app.toml", from: null, to: bytes("[a]\n  b = 1\n") } }).to).toBe("| [a]\n|   b = 1\n| ");
  });
});
