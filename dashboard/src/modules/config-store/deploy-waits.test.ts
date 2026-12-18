import { expect, it } from "vitest";
import { deployWaits, mountSplit, sharedRegion } from "./deploy-waits";

const servers = [{ id: "m1", name: "machine-1", region: "fsn" }, { id: "m2", name: "machine-2", region: "syd" }];
const volumes = [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }] }];
const copy = (machineId: string, role: "writer" | "slot" = "writer") => ({ machineId, name: `shop-production_vol-v1`, role });
const postgres = { name: "postgres", replicas: 1 };
const web = { name: "web", replicas: 2 };

it("names a Service whose Volume is on a Server outside the region it is kept in, in the Deploy's words", () => {
  const moved = deployWaits({ services: [web, postgres], home: "syd", volumes, copies: [copy("m1")], servers });
  expect(moved).toEqual([{ service: "postgres", why: "its Volume pg-data is in fsn. Move it with ployz volume mirror pg-data --to <a server in syd> --wait, then ployz service move postgres --to that server, or run it in fsn", refused: false }]);
  const pinned = deployWaits({ services: [{ ...postgres, replicas: { syd: 1 } }], home: "fsn", volumes, copies: [copy("m1")], servers });
  expect(pinned).toEqual([{ service: "postgres", why: "its Volume pg-data is in fsn. Move it with ployz volume mirror pg-data --to <a server in syd> --wait, then ployz service move postgres --to that server, or run it in fsn", refused: false }]);
  const unlabelled = deployWaits({ services: [postgres], home: "syd", volumes, copies: [copy("m1")], servers: [{ id: "m1", name: "machine-1", region: null }, { id: "m2", name: "machine-2", region: "syd" }] });
  expect(unlabelled).toEqual([{ service: "postgres", why: "its Volume pg-data is in default. Move it with ployz volume mirror pg-data --to <a server in syd> --wait, then ployz service move postgres --to that server, or run it in default", refused: false }]);
});

it("names a Service the Deploy refuses, in the Engine's words, when a Service kept elsewhere shares its Volume", () => {
  const reader = { name: "reader", replicas: { syd: 1 } };
  const shared = [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }, { service: "reader" }] }];
  const head = (service: string, other: string) => `${service} and ${other} share the Volume pg-data, so they have to run in the same region. `;
  const located = deployWaits({ services: [postgres, reader], home: "fsn", volumes: shared, copies: [copy("m1")], servers });
  expect(located).toEqual([{ service: "reader", why: `${head("reader", "postgres")}pg-data is in fsn and reader is set to syd. Set reader to fsn`, refused: true }]);
  const split = deployWaits({ services: [{ ...postgres, replicas: { fsn: 1 } }, { name: "reader", replicas: 1 }], home: "syd", volumes: shared, copies: [copy("m1")], servers });
  expect(split).toEqual(located);
  expect(deployWaits({ services: [postgres, { name: "reader", replicas: 1 }], home: "syd", volumes: shared, copies: [copy("m1")], servers }).every(({ refused }) => !refused)).toBe(true);
});

it("reads a Volume on a Server with no region as in default", () => {
  const unlabelled = deployWaits({ services: [{ ...postgres, replicas: { fsn: 1 } }, { name: "reader", replicas: { syd: 1 } }], home: "fsn",
    volumes: [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }, { service: "reader" }] }], copies: [copy("m1")],
    servers: [{ id: "m1", name: "machine-1", region: null }, { id: "m2", name: "machine-2", region: "syd" }] });
  const head = "postgres and reader share the Volume pg-data, so they have to run in the same region. ";
  expect(unlabelled.map(({ service, why }) => [service, why])).toEqual([
    ["postgres", `${head}pg-data is in default and postgres is set to fsn. Set postgres to default`],
    ["reader", `reader and postgres share the Volume pg-data, so they have to run in the same region. pg-data is in default and reader is set to syd. Set reader to default`],
  ]);
});

it("asks Services sharing a Volume not made yet to agree on a region, not to swap", () => {
  const unmade = deployWaits({ services: [postgres, { name: "reader", replicas: { syd: 1 } }], home: "fsn",
    volumes: [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }, { service: "reader" }] }], copies: [], servers });
  const once = "postgres and reader share the Volume pg-data, so they have to run in the same region. pg-data isn't made yet. postgres is set to fsn and reader is set to syd. Set them all to one region";
  expect(unmade.map(({ why }) => why)).toEqual([once, once]);
});

it("holds a Service in Scale to the region its Volume is in, even when a sharer is set elsewhere", () => {
  const shared = [{ id: "v1", name: "pg-data", mounts: [{ service: "extra" }, { service: "postgres" }, { service: "reader" }] }];
  const services = [{ name: "extra", replicas: { syd: 1 } }, postgres, { name: "reader", replicas: 1 }];
  expect(sharedRegion("postgres", { services, home: "fsn", volumes: shared, copies: [copy("m1")], servers }))
    .toEqual({ region: "fsn", volume: "pg-data", sharers: ["extra", "reader"], located: true });
});

it("holds Services sharing a Volume not made yet to the region they are all set to, and leaves them free when they differ", () => {
  const shared = [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }, { service: "reader" }] }];
  const together = [{ ...postgres, replicas: { fsn: 1 } }, { name: "reader", replicas: { fsn: 1 } }];
  const apart = [postgres, { name: "reader", replicas: { syd: 1 } }];
  expect(sharedRegion("reader", { services: together, home: "fsn", volumes: shared, copies: [], servers }))
    .toEqual({ region: "fsn", volume: "pg-data", sharers: ["postgres"], located: false });
  for (const service of ["postgres", "reader"]) {
    expect(sharedRegion(service, { services: apart, home: "fsn", volumes: shared, copies: [], servers })).toBeNull();
  }
});

it("says before a mount that a Service set to another region can't share the Volume, in the Deploy's words", () => {
  const volume = { id: "v1", name: "pg-data", mounts: [{ service: "postgres" }] };
  const lens = { services: [postgres, { name: "extra", replicas: { syd: 1 } }, { name: "near", replicas: 1 }], home: "fsn", copies: [copy("m1")], servers };
  expect(mountSplit("extra", volume, lens)).toEqual({ short: "Must run in fsn", why: "To mount pg-data, set extra to fsn" });
  expect(mountSplit("near", volume, lens)).toBeNull();
  const unlabelled = [{ id: "m1", name: "machine-1", region: null }, { id: "m2", name: "machine-2", region: "syd" }];
  expect(mountSplit("extra", volume, { ...lens, home: "fsn", servers: unlabelled })?.why)
    .toBe("To mount pg-data, set extra to default");
  expect(mountSplit("extra", volume, { ...lens, copies: [] })?.why).toBe("To mount pg-data, set extra to fsn");
});

it("holds a Service mounting a made Volume to the Volume's region, wherever its sharers run", () => {
  const volume = { id: "v1", name: "pg-data", mounts: [{ service: "postgres" }] };
  const lens = { services: [postgres, { name: "visitor", replicas: { syd: 1 } }], home: "syd", copies: [copy("m1")], servers };
  expect(mountSplit("visitor", volume, lens)).toEqual({ short: "Must run in fsn", why: "To mount pg-data, set visitor to fsn" });
  expect(mountSplit("visitor", volume, { ...lens, services: [postgres, { name: "visitor", replicas: { fsn: 1 } }] })).toBeNull();
});

it("names a Service whose Volume has only a mirror in its region, as the Deploy looks for the copy it writes to", () => {
  const waits = deployWaits({ services: [postgres], home: "syd", volumes, copies: [copy("m1"), copy("m2", "slot")], servers });
  expect(waits).toEqual([{ service: "postgres", why: "its Volume pg-data is in fsn. Move it with ployz volume mirror pg-data --to <a server in syd> --wait, then ployz service move postgres --to that server, or run it in fsn", refused: false }]);
});

it("names no Service whose Volume is written in its region", () => {
  expect(deployWaits({ services: [postgres], home: "fsn", volumes, copies: [copy("m1")], servers })).toEqual([]);
  expect(deployWaits({ services: [postgres], home: "fsn", volumes, copies: [copy("m1"), copy("m2", "slot")], servers })).toEqual([]);
  // Not deployed yet: no Server holds it.
  expect(deployWaits({ services: [postgres], home: "syd", volumes, copies: [], servers })).toEqual([]);
});

it("names each Service kept in a region no Server is in, once the Servers are known", () => {
  const waits = deployWaits({ services: [web, { name: "api", replicas: { fsn: 1, fra: 1, nbg: 1 } }], home: "fra", volumes: [], copies: [], servers });
  expect(waits).toEqual([{ service: "web", why: "no Server in fra", refused: false }, { service: "api", why: "no Server in fra or nbg", refused: false }]);
  expect(deployWaits({ services: [web], home: "fra", volumes: [], copies: [], servers: [] })).toEqual([]);
});

it("names a Service whose Volume is on a Server its row doesn't match, though another Server in the region does", () => {
  const pooled = [{ id: "m1", name: "machine-1", region: "fsn" }, { id: "m3", name: "boat-1", region: "fsn", labels: { pool: "boat" } }];
  const boat = { ...postgres, replicas: [{ pool: "boat", count: 1 }] };
  expect(deployWaits({ services: [boat], home: "fsn", volumes, copies: [copy("m1")], servers: pooled })).toEqual([{
    service: "postgres",
    why: "its Volume pg-data is on machine-1, which its row of replicas doesn't match. Move it with ployz volume mirror pg-data --to <a server the row matches> --wait, then ployz service move postgres --to that server, or set the row to match machine-1",
    refused: false,
  }]);
  expect(deployWaits({ services: [boat], home: "fsn", volumes, copies: [copy("m3")], servers: pooled })).toEqual([]);
});

it("refuses a Service whose rows are all in one region when a Service sharing its Volume not made yet is kept apart", () => {
  const shared = [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }, { service: "reader" }] }];
  const [unpooled, boat] = [{ region: "fsn", count: 1 }, { region: "fsn", pool: "boat", count: 1 }] as const;
  const rows = { ...postgres, replicas: [unpooled, boat] };
  const waits = deployWaits({ services: [rows, { name: "reader", replicas: { syd: 1 } }], home: "fsn", volumes: shared, copies: [], servers });
  expect(waits.find(({ service }) => service === "postgres")?.refused).toBe(true);
});

it("names a Volume outside a Service's row before a sharer kept elsewhere, as the Deploy does", () => {
  const shared = [{ id: "v1", name: "pg-data", mounts: [{ service: "postgres" }, { service: "reader" }] }];
  const row = { ...postgres, replicas: [{ region: "fsn", count: 1 }] };
  const waits = deployWaits({ services: [row, { name: "reader", replicas: { syd: 1 } }], home: "fsn", volumes: shared, copies: [copy("m2")], servers });
  expect(waits.find(({ service }) => service === "postgres")).toEqual({
    service: "postgres",
    why: "its Volume pg-data is on machine-2, which its row of replicas doesn't match. Move it with ployz volume mirror pg-data --to <a server the row matches> --wait, then ployz service move postgres --to that server, or set the row to match machine-2",
    refused: false,
  });
});
