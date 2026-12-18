import { describe, expect, it } from "vitest";
import { planSwitch, type PublicAddress } from "#/modules/ingress/addresses";

const custom = (hostname: string): PublicAddress => ({
  project: "shop",
  environment: "production",
  service: "web",
  kind: "custom",
  hostname,
  prefix: null,
  status: "ready",
  reason: null,
  undeployed: false,
  records: [],
});

describe("planSwitch", () => {
  it("names each custom domain's record in the zone of its registrable domain", () => {
    const hostnames = ["example.com", "app.example.com", "example.co.uk", "app.example.co.uk", "api.eu.example.co.uk"];
    const plan = planSwitch({
      to: "public",
      setup: null,
      hosted: "acme.ployz.app",
      addresses: { addresses: hostnames.map(custom), partial: false },
      servers: [],
      gap: null,
    });
    expect(Object.fromEntries(plan.records.map((record) => [record.hostname, record.next?.name]))).toEqual({
      "example.com": "@",
      "app.example.com": "app",
      "example.co.uk": "@",
      "app.example.co.uk": "app",
      "api.eu.example.co.uk": "api.eu",
    });
  });
});
