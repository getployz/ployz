// Serves the images the Ployz daemon pins from ployz.sh, which has an IPv6 address; ghcr.io
// doesn't. Docker pulls them as ployz.sh/<repository>@sha256:…, this passes each manifest and blob
// request through to ghcr.io unchanged, and Docker checks every byte against the pinned digest.
// A blob answers with ghcr.io's redirect to its blob host, which has an IPv6 address, so layers
// never pass through here. A manifest named by digest never changes, so the edge keeps it.
const REGISTRY = "https://ghcr.io";
const REPOSITORIES = new Set(["getployz/corrosion", "getployz/ployz-collector", "psviderski/unregistry"]);
const OBJECT = /^([a-z0-9]+(?:[._-][a-z0-9]+)*(?:\/[a-z0-9]+(?:[._-][a-z0-9]+)*)*)\/(manifests|blobs)\/(sha256:[0-9a-f]{64})$/;
const PASSED = ["content-type", "content-length", "docker-content-digest", "etag", "location"];
const API = { "docker-distribution-api-version": "registry/2.0" };
const TOKEN_SECONDS = 60;
const MANIFEST_SECONDS = 86400;

export async function onRequest({ request, params, waitUntil }) {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response("Method not allowed\n", { status: 405, headers: { allow: "GET, HEAD" } });
  }
  const path = [].concat(params.path ?? []).join("/");
  if (path === "") {
    return Response.json({}, { headers: API });
  }
  const object = OBJECT.exec(path);
  if (!object || !REPOSITORIES.has(object[1])) {
    return Response.json({ errors: [{ code: "NAME_UNKNOWN", message: "ployz.sh serves only the images Ployz pins" }] },
      { status: 404, headers: API });
  }
  const [, repository, kind, digest] = object;
  const cache = caches.default;
  const accept = request.headers.get("accept") ?? "";
  // Docker asks for a manifest with the media types it accepts, so they are part of its key.
  const kept = kind === "manifests" && request.method === "GET"
    ? new Request(`https://ployz.sh/v2/${path}?accept=${encodeURIComponent(accept)}`) : null;
  const hit = kept && await cache.match(kept);
  if (hit) return hit;
  let upstream;
  try {
    const headers = { authorization: `Bearer ${await token(cache, repository, waitUntil)}`, "user-agent": "ployz.sh-images" };
    if (accept !== "") headers.accept = accept;
    upstream = await fetch(`${REGISTRY}/v2/${repository}/${kind}/${digest}`, {
      method: request.method,
      headers,
      redirect: "manual",
    });
  } catch {
    return new Response("Could not reach ghcr.io\n", { status: 502 });
  }
  const headers = new Headers(API);
  for (const name of PASSED) {
    const value = upstream.headers.get(name);
    if (value !== null) headers.set(name, value);
  }
  if (!kept || upstream.status !== 200) {
    headers.set("cache-control", "no-store");
    return new Response(upstream.body, { status: upstream.status, headers });
  }
  headers.set("cache-control", `public, max-age=${MANIFEST_SECONDS}, immutable`);
  const response = new Response(await upstream.arrayBuffer(), { status: 200, headers });
  waitUntil(cache.put(kept, response.clone()));
  return response;
}

// ghcr.io's anonymous pull token for `repository`, kept briefly so a burst of pulls asks once.
async function token(cache, repository, waitUntil) {
  const key = new Request(`https://ployz.sh/v2/token/${repository}`);
  const hit = await cache.match(key);
  if (hit) return (await hit.json()).token;
  const grant = await fetch(`${REGISTRY}/token?scope=repository:${repository}:pull&service=ghcr.io`);
  if (!grant.ok) throw new Error(`ghcr.io token ${grant.status}`);
  const { token } = await grant.json();
  waitUntil(cache.put(key, Response.json({ token }, { headers: { "cache-control": `max-age=${TOKEN_SECONDS}` } })));
  return token;
}
