/** Every response, error answers and static files included: never framed (clickjacking the Deploy and delete dialogs), always over HTTPS. */
export const SECURITY_HEADERS = {
  "x-frame-options": "DENY",
  "x-content-type-options": "nosniff",
  "referrer-policy": "strict-origin-when-cross-origin",
  "strict-transport-security": "max-age=31536000",
} as const;

// img-src stops markup that slips past rendering from loading a picture off a host that logs the URL; only our own
// files and GitHub avatars load. connect-src stays unset: the PostHog proxy host is runtime config, and a Server may
// be reached through any relay.
const EVERY_PAGE = [
  "frame-ancestors 'none'",
  "img-src 'self' data: blob: https://avatars.githubusercontent.com",
  "object-src 'none'",
  "base-uri 'none'",
];

/**
 * The marketing site's pages, built in another repository with inline scripts that carry no nonce.
 * ponytail: script-src is missing here, so a script injected into a marketing page still runs on our origin.
 */
export const MARKETING_CONTENT_SECURITY_POLICY = EVERY_PAGE.join("; ");

/**
 * Only scripts that carry this response's `nonce`, and the ones they load, run. No host is listed, not even our own:
 * PostHog's host serves scripts any PostHog customer can write. `wasm-unsafe-eval` compiles the SDK's WASM.
 */
export const contentSecurityPolicy = (nonce: string) =>
  [...EVERY_PAGE, "form-action 'self'", `script-src 'nonce-${nonce}' 'strict-dynamic' 'wasm-unsafe-eval'`].join("; ");

/**
 * Sets every security header on an answer in place, since Start knows a redirect by its Response object. A handler that
 * wrote its own policy keeps it.
 */
export function secureHeaders(headers: Headers, nonce: string) {
  for (const [name, value] of Object.entries(SECURITY_HEADERS)) headers.set(name, value);
  if (!headers.has("content-security-policy")) headers.set("content-security-policy", contentSecurityPolicy(nonce));
}
