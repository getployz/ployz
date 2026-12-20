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

/** `address`'s 16 bytes, with `::` expanded and a dotted IPv4 tail read as its last 4. */
function ipv6Bytes(address: string): number[] {
  const dotted = /(\d+)\.(\d+)\.(\d+)\.(\d+)$/u.exec(address);
  const hex = dotted === null ? address : address.slice(0, dotted.index) + "0:0";
  const [head = "", tail] = hex.split("::");
  const groups = (part: string) => part === "" ? [] : part.split(":").map((group) => Number.parseInt(group, 16));
  const front = groups(head);
  const back = tail === undefined ? [] : groups(tail);
  const words = [...front, ...Array<number>(8 - front.length - back.length).fill(0), ...back];
  const bytes = words.flatMap((word) => [word >> 8, word & 0xff]);
  if (dotted !== null) bytes.splice(12, 4, ...dotted.slice(1, 5).map(Number));
  return bytes;
}

const dottedOf = (bytes: ReadonlyArray<number>) => bytes.join(".");

/**
 * Whether `address` is loopback, private, link-local (cloud metadata), shared, multicast or reserved, including an
 * IPv4 address carried inside an IPv6 one: mapped (`::ffff:a.b.c.d`), compatible (`::a.b.c.d`) or 6to4 (`2002:…`).
 */
export function privateAddress(address: string): boolean {
  const family = isIP(address);
  if (family === 4) return blocked.check(address, "ipv4");
  if (family !== 6) return true;
  if (blocked.check(address, "ipv6")) return true;
  const bytes = ipv6Bytes(address);
  const zeros = (from: number, to: number) => bytes.slice(from, to).every((byte) => byte === 0);
  if (zeros(0, 10) && ((bytes[10] === 0xff && bytes[11] === 0xff) || zeros(10, 12))) return blocked.check(dottedOf(bytes.slice(12)), "ipv4");
  if (bytes[0] === 0x20 && bytes[1] === 0x02) return blocked.check(dottedOf(bytes.slice(2, 6)), "ipv4");
  return false;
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
