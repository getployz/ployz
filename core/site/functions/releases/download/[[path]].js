// Serves Ployz's GitHub release assets from ployz.sh, which has an IPv6 address; github.com and its
// asset hosts don't. The assets are passed through unchanged, so installers verify the signed
// checksums exactly as they do from GitHub. A release's assets don't change once published, so
// each data center keeps what it fetched and answers Range requests from it.
const RELEASES = "https://github.com/getployz/ployz/releases/download/";
const ASSET = /^v[0-9A-Za-z.+-]+\/[0-9A-Za-z][0-9A-Za-z._+-]*$/;
const PASSED = ["content-type", "content-length", "content-range", "etag", "last-modified"];
const KEPT = "public, max-age=86400";

export async function onRequest({ request, params, waitUntil }) {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response("Method not allowed\n", { status: 405, headers: { allow: "GET, HEAD" } });
  }
  const path = [].concat(params.path ?? []).join("/");
  if (!ASSET.test(path)) {
    return new Response("Not found\n", { status: 404 });
  }
  const key = new URL(request.url);
  key.search = "";
  const range = request.headers.get("range");
  const lookup = new Request(key, { headers: range ? { range } : {} });
  const kept = await caches.default.match(lookup);
  if (kept) return answer(request, kept, "HIT");

  let upstream;
  try {
    upstream = await fetch(RELEASES + path, {
      headers: { "user-agent": "ployz.sh-releases", ...(range ? { range } : {}) },
    });
  } catch {
    return new Response("Could not reach GitHub releases\n", { status: 502 });
  }
  const headers = new Headers({ "accept-ranges": "bytes" });
  for (const name of PASSED) {
    const value = upstream.headers.get(name);
    if (value !== null) headers.set(name, value);
  }
  if (upstream.status === 200) {
    headers.set("cache-control", KEPT);
    const response = new Response(upstream.body, { status: 200, headers });
    waitUntil(caches.default.put(key, response.clone()));
    return answer(request, response, "MISS");
  }
  if (upstream.status === 206) {
    waitUntil(keep(key, path));
  }
  headers.set("cache-control", "no-store");
  return answer(request, new Response(upstream.body, { status: upstream.status, headers }), "MISS");
}

async function keep(key, path) {
  const whole = await fetch(RELEASES + path, { headers: { "user-agent": "ployz.sh-releases" } });
  if (whole.status !== 200) return;
  const headers = new Headers({ "accept-ranges": "bytes", "cache-control": KEPT });
  for (const name of PASSED) {
    const value = whole.headers.get(name);
    if (value !== null) headers.set(name, value);
  }
  await caches.default.put(key, new Response(whole.body, { status: 200, headers }));
}

function answer(request, response, cache) {
  const headers = new Headers(response.headers);
  headers.set("x-ployz-cache", cache);
  const body = request.method === "HEAD" ? null : response.body;
  return new Response(body, { status: response.status, headers });
}
