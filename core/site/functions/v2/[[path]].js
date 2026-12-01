// Serves the images the Ployz daemon pins from ployz.sh, which has an IPv6 address; ghcr.io
// doesn't. Docker pulls them as ployz.sh/<repository>@sha256:…, this passes each manifest and blob
// request through to ghcr.io unchanged, and Docker checks every byte against the pinned digest.
// Blobs answer with ghcr.io's redirect to its blob host, which has an IPv6 address, so layers
// never pass through here.
const REGISTRY = "https://ghcr.io";
const REPOSITORIES = new Set(["getployz/corrosion", "getployz/ployz-collector", "psviderski/unregistry"]);
const OBJECT = /^([a-z0-9]+(?:[._-][a-z0-9]+)*(?:\/[a-z0-9]+(?:[._-][a-z0-9]+)*)*)\/(manifests|blobs)\/(sha256:[0-9a-f]{64})$/;
const PASSED = ["content-type", "content-length", "docker-content-digest", "etag", "location"];
const API = { "docker-distribution-api-version": "registry/2.0" };

export async function onRequest({ request, params }) {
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
  let upstream;
  try {
    const grant = await fetch(`${REGISTRY}/token?scope=repository:${repository}:pull&service=ghcr.io`);
    const { token } = await grant.json();
    const headers = { authorization: `Bearer ${token}`, "user-agent": "ployz.sh-images" };
    const accept = request.headers.get("accept");
    if (accept !== null) headers.accept = accept;
    upstream = await fetch(`${REGISTRY}/v2/${repository}/${kind}/${digest}`, {
      method: request.method,
      headers,
      redirect: "manual",
    });
  } catch {
    return new Response("Could not reach ghcr.io\n", { status: 502 });
  }
  const headers = new Headers({ ...API, "cache-control": "no-store" });
  for (const name of PASSED) {
    const value = upstream.headers.get(name);
    if (value !== null) headers.set(name, value);
  }
  return new Response(upstream.body, { status: upstream.status, headers });
}
