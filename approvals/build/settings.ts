/** What a self-hoster sets when they build the page. Nothing in the source names a domain. */
export type Settings = {
  /** The page's own domain, and the relying party of every passkey made on it. */
  readonly domain: string;
  /** The origin of the one Ployz Cloud this copy takes requests from. */
  readonly cloud: string;
  /** The relay the page reaches Servers through. */
  readonly relay: string;
};

const DOMAIN = /^(?=.{1,253}$)[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)+$/u;

function origin(name: string, value: string | undefined): string {
  const url = URL.parse(value ?? "");
  if (url === null || url.protocol !== "https:" || value !== url.origin) {
    throw new Error(`Set ${name} to an https origin with no path, such as https://cloud.example.com.`);
  }
  return url.origin;
}

/**
 * The settings in `env`. Refuses a Cloud at the page's domain or under it: a browser lets a page use the passkeys of any
 * domain above its own, so that Cloud could ask for this page's passkeys itself.
 */
export function readSettings(env: Readonly<Record<string, string | undefined>>): Settings {
  const domain = env["APPROVALS_DOMAIN"] ?? "";
  if (!DOMAIN.test(domain)) throw new Error("Set APPROVALS_DOMAIN to the page's own domain, such as approve.example.net.");
  const cloud = origin("APPROVALS_CLOUD", env["APPROVALS_CLOUD"]);
  const { hostname } = new URL(cloud);
  if (hostname === domain || hostname.endsWith(`.${domain}`)) {
    throw new Error(`${hostname} could use passkeys made on ${domain}. Serve the page from a domain that isn't Ployz Cloud's or above it.`);
  }
  return { domain, cloud, relay: origin("APPROVALS_RELAY", env["APPROVALS_RELAY"] ?? "https://relay.ployz.dev") };
}

/** The page's Content-Security-Policy, less what only a header can say. */
export function contentPolicy({ cloud, relay }: Settings): string {
  return [
    "default-src 'none'",
    "script-src 'self' 'wasm-unsafe-eval'",
    "style-src 'self'",
    "font-src 'self'",
    `connect-src 'self' ${cloud} ${relay} ${relay.replace("https:", "wss:")}`,
    "base-uri 'none'",
    "form-action 'none'",
    "require-trusted-types-for 'script'",
    "trusted-types 'none'",
  ].join("; ");
}

/** Every header the page is served with, in the `_headers` form static hosts read. */
export function headersFile(settings: Settings): string {
  const headers = {
    "Content-Security-Policy": `${contentPolicy(settings)}; frame-ancestors 'none'`,
    "X-Frame-Options": "DENY",
    "Cross-Origin-Opener-Policy": "same-origin",
    "Cross-Origin-Resource-Policy": "same-origin",
    "Permissions-Policy": "publickey-credentials-get=(self), publickey-credentials-create=(self)",
    "Referrer-Policy": "no-referrer",
    "Strict-Transport-Security": "max-age=63072000",
    "X-Content-Type-Options": "nosniff",
    "Cache-Control": "no-cache",
  };
  return `/*\n${Object.entries(headers).map(([name, value]) => `  ${name}: ${value}\n`).join("")}`;
}
