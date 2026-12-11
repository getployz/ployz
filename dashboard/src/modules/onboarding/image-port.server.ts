import { Effect, Option, Schema } from "effect";

const REGISTRIES = new Map([
  ["docker.io", "registry-1.docker.io"],
  ["ghcr.io", "ghcr.io"],
  ["quay.io", "quay.io"],
  ["public.ecr.aws", "public.ecr.aws"],
  ["mcr.microsoft.com", "mcr.microsoft.com"],
  ["registry.gitlab.com", "registry.gitlab.com"],
]);
const MANIFESTS = [
  "application/vnd.oci.image.index.v1+json",
  "application/vnd.docker.distribution.manifest.list.v2+json",
  "application/vnd.oci.image.manifest.v1+json",
  "application/vnd.docker.distribution.manifest.v2+json",
].join(", ");
const TIMEOUT_MS = 5_000;

const Registry = Schema.Struct({
  manifests: Schema.optional(Schema.Array(Schema.Struct({
    digest: Schema.String,
    platform: Schema.optional(Schema.Struct({ os: Schema.optional(Schema.String), architecture: Schema.optional(Schema.String) })),
  }))),
  config: Schema.optional(Schema.Struct({ digest: Schema.optional(Schema.String), ExposedPorts: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)) })),
});
const decodeRegistry = Schema.decodeUnknownOption(Registry);
const decodeToken = Schema.decodeUnknownOption(Schema.Struct({ token: Schema.optional(Schema.String), access_token: Schema.optional(Schema.String) }));

type Reference = { readonly host: string; readonly repository: string; readonly reference: string };

/** Where a public image lives, for the registries a new user's link can name; null for any other. */
export function imageLocation(image: string): Reference | null {
  const [named = "", digest] = image.trim().split("@");
  const segments = named.split("/");
  const first = segments[0] ?? "";
  const explicit = segments.length > 1 && (/[.:]/u.test(first) || first === "localhost");
  const registry = explicit ? first : "docker.io";
  const host = REGISTRIES.get(registry === "index.docker.io" ? "docker.io" : registry);
  if (host === undefined) return null;
  const path = (explicit ? segments.slice(1) : segments).join("/");
  const tagAt = path.lastIndexOf(":");
  const repository = tagAt === -1 ? path : path.slice(0, tagAt);
  const tag = tagAt === -1 ? "latest" : path.slice(tagAt + 1);
  if (!/^[a-z0-9]+(?:[._/-][a-z0-9]+)*$/u.test(repository)) return null;
  return {
    host,
    repository: host === "registry-1.docker.io" && !repository.includes("/") ? `library/${repository}` : repository,
    reference: digest ?? tag,
  };
}

/** The lowest TCP port an image's config exposes, from Docker's `ExposedPorts` keys (`80/tcp`); null when none. */
export function lowestTcpPort(keys: readonly string[]): number | null {
  const ports = keys
    .map((key) => /^(\d{1,5})(?:\/tcp)?$/u.exec(key)?.[1])
    .map(Number)
    .filter((port) => Number.isInteger(port) && port > 0 && port < 65_536);
  return ports.length === 0 ? null : Math.min(...ports);
}

function bearer(challenge: string | null, repository: string) {
  if (challenge === null || !/^bearer /iu.test(challenge)) return null;
  const fields = Object.fromEntries([...challenge.matchAll(/(\w+)="([^"]*)"/gu)].map(([, key, value]) => [key, value]));
  if (!fields.realm?.startsWith("https://")) return null;
  const url = new URL(fields.realm);
  if (fields.service) url.searchParams.set("service", fields.service);
  url.searchParams.set("scope", `repository:${repository}:pull`);
  return url;
}

async function readPort(location: Reference, signal: AbortSignal) {
  const base = `https://${location.host}/v2/${location.repository}`;
  let authorization: string | undefined;
  const get = async (path: string, accept: string) => {
    const send = () => {
      const headers = new Headers({ accept });
      if (authorization !== undefined) headers.set("authorization", authorization);
      return fetch(`${base}/${path}`, { headers, signal });
    };
    let response = await send();
    if (response.status === 401 && authorization === undefined) {
      const realm = bearer(response.headers.get("www-authenticate"), location.repository);
      if (realm === null) return null;
      const answer = await fetch(realm, { signal });
      const token = answer.ok ? Option.getOrNull(decodeToken(await answer.json())) : null;
      const value = token?.token ?? token?.access_token;
      if (!value) return null;
      authorization = `Bearer ${value}`;
      response = await send();
    }
    return response.ok ? Option.getOrNull(decodeRegistry(await response.json())) : null;
  };

  let manifest = await get(`manifests/${location.reference}`, MANIFESTS);
  const index = manifest?.manifests;
  if (index !== undefined) {
    const linux = index.find((entry) => entry.platform?.os === "linux" && entry.platform.architecture === "amd64")
      ?? index.find((entry) => entry.platform?.os === "linux");
    manifest = linux === undefined ? null : await get(`manifests/${linux.digest}`, MANIFESTS);
  }
  const config = manifest?.config?.digest;
  if (config === undefined) return null;
  const blob = await get(`blobs/${config}`, "application/json");
  return lowestTcpPort(Object.keys(blob?.config?.ExposedPorts ?? {}));
}

/**
 * The port a public image says it serves on, read from its registry: the lowest TCP port its config exposes. Null when
 * it exposes none, lives in a registry Cloud doesn't read, or can't be read in time.
 */
export const imageHttpPort = Effect.fn("Onboarding.imageHttpPort")(function* (image: string) {
  const location = imageLocation(image);
  if (location === null) return null;
  return yield* Effect.tryPromise((signal) => readPort(location, AbortSignal.any([signal, AbortSignal.timeout(TIMEOUT_MS)]))).pipe(
    Effect.orElseSucceed(() => null),
  );
});
