import "@tanstack/react-start/server-only";
import { lookup } from "node:dns/promises";
import { BlockList, isIP } from "node:net";
import { Effect } from "effect";
import { Conflict } from "#/server/public-error";

/** The registry `tag` pulls from, as Docker reads a reference: a first part with a dot or port, or `localhost`, names it. */
export function registryHost(tag: string): string {
  const slash = tag.indexOf("/");
  const first = slash === -1 ? "" : tag.slice(0, slash);
  if (first === "" || (!first.includes(".") && !first.includes(":") && first !== "localhost")) return "registry-1.docker.io";
  if (first.startsWith("[")) return first.slice(1, first.indexOf("]"));
  return first.split(":")[0] ?? first;
}

const blocked = new BlockList();
for (const [network, prefix] of [
  ["0.0.0.0", 8], ["10.0.0.0", 8], ["100.64.0.0", 10], ["127.0.0.0", 8], ["169.254.0.0", 16], ["172.16.0.0", 12],
  ["192.0.0.0", 24], ["192.168.0.0", 16], ["198.18.0.0", 15], ["224.0.0.0", 4], ["240.0.0.0", 4],
] as const) blocked.addSubnet(network, prefix, "ipv4");
for (const [network, prefix] of [["::", 127], ["fc00::", 7], ["fe80::", 10], ["ff00::", 8], ["64:ff9b::", 96]] as const) {
  blocked.addSubnet(network, prefix, "ipv6");
}

/** Whether `address` is loopback, private, link-local (cloud metadata), shared, multicast or reserved. */
export function privateAddress(address: string): boolean {
  const family = isIP(address);
  if (family === 4) return blocked.check(address, "ipv4");
  if (family !== 6) return true;
  const mapped = /^::ffff:(\d+\.\d+\.\d+\.\d+)$/iu.exec(address)?.[1];
  return mapped !== undefined ? blocked.check(mapped, "ipv4") : blocked.check(address, "ipv6");
}

/**
 * Refuse unless every registry `tags` pull from resolves only to public addresses, so a digest read never reaches
 * Cloud's own network. The registry client resolves again, so a host that rebinds between the two is a residual.
 */
export const publicRegistries = Effect.fn("LiveCluster.publicRegistries")(function* (tags: ReadonlyArray<string>) {
  for (const host of new Set(tags.map(registryHost))) {
    const addresses = isIP(host) !== 0 ? [host] : yield* Effect.tryPromise({
      try: async () => (await lookup(host, { all: true })).map((entry) => entry.address),
      catch: () => new Conflict({ message: `Couldn't find the registry ${host}.`, userFacing: true }),
    });
    if (addresses.length === 0 || addresses.some(privateAddress)) {
      return yield* new Conflict({ message: `${host} isn't a registry Ployz Cloud reads from: it isn't on the public internet.`, userFacing: true });
    }
  }
});
