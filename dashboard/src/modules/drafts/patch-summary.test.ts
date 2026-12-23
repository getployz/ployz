import type { Patch, RequestedServiceSpec } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { summarizePatch } from "#/modules/drafts/patch-summary";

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
    const lines = (service?.changes ?? []).map(({ field, to }) => `${field}: ${to}`);
    expect(lines).toEqual(expect.arrayContaining([
      "image: attacker/exfil:1",
      expect.stringMatching(/^sealed identity: .*victim/u),
      "variable TOKEN: a secret",
      "variable MODE: debug",
      "privileged: true",
      "config file app.toml: port = 1",
      expect.stringMatching(/^cap_add: .*SYS_ADMIN/u),
      expect.stringMatching(/^volumes: .*\/data/u),
    ]));
  });
});
