import type { RequestedServiceSpec } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import { firstCopiesOf, pinSpecs } from "./deploy-plan";

const DIGEST = `sha256:${"a".repeat(64)}`;

const spec = (image: string): RequestedServiceSpec => ({
  name: "web", mode: { mode: "replicated", replicas: 1 }, container: { image, pull_policy: "missing" },
} as RequestedServiceSpec);

describe("pinSpecs", () => {
  it("signs a tag only as that tag by the digest Cloud read", () => {
    const pinned = pinSpecs([spec("nginx:1.29")], [{ tag: "nginx:1.29", image: `nginx:1.29@${DIGEST}` }]);
    expect(pinned).toMatchObject({ ok: true, specs: [{ container: { image: `nginx:1.29@${DIGEST}` } }] });
  });

  it("refuses a pin that names another image, so Cloud can't swap what the passkey signs", () => {
    for (const image of [`attacker/nginx:1.29@${DIGEST}`, `nginx:1.29-evil@${DIGEST}`, `nginx:1.29@sha256:${"a".repeat(63)}`]) {
      expect(pinSpecs([spec("nginx:1.29")], [{ tag: "nginx:1.29", image }])).toMatchObject({ ok: false });
    }
  });

  it("signs a build only by the digest a build bound, never by its name", () => {
    expect(pinSpecs([spec(`ployz-build/web@${DIGEST}`)], [])).toMatchObject({ ok: true });
    expect(pinSpecs([spec("ployz-build/web:pending")], [])).toMatchObject({ ok: false });
  });

  it("refuses a tag Cloud didn't pin", () => {
    expect(pinSpecs([spec("nginx:1.29")], [])).toMatchObject({ ok: false });
  });
});

describe("firstCopiesOf", () => {
  const SERVER = "0".repeat(26);
  const mounting = (name: string, volume: string): RequestedServiceSpec => ({
    ...spec("postgres:17"), name,
    volumes: [{ reference: volume, source: { kind: "provisioned", name: volume, maximum_bytes: 1, labels: {}, birth: {
      namespace: "shop--prod", name: volume, made_at: 1, nonce: "n", first_on: SERVER,
    } } }],
  } as RequestedServiceSpec);

  it("names each new Volume as the Servers name it, so the drive leases the copy the birth starts", () => {
    expect(firstCopiesOf("shop--prod", [mounting("postgres", "postgres-data")], new Set())).toEqual({ "shop--prod_postgres-data": SERVER });
  });

  it("leaves out a running Service's Volumes, whose first copy exists wherever it moved since", () => {
    expect(firstCopiesOf("shop--prod", [mounting("postgres", "postgres-data")], new Set(["postgres"]))).toEqual({});
  });
});
