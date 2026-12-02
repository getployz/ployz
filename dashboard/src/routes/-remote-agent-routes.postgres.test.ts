import { createStartHandler, defaultStreamHandler } from "@tanstack/react-start/server";
import { afterAll, expect, it } from "vitest";
import { runAsSelfHostedCloud } from "#/test/config-environment";

runAsSelfHostedCloud();

const CLOUD = "https://cloud.example.test";
const ALIAS = "https://alias.example.test";
const ENV = { APP_URL: CLOUD, BETTER_AUTH_TRUSTED_ORIGINS: ALIAS };
const saved = Object.keys(ENV).map((name) => [name, process.env[name]] as const);
Object.assign(process.env, ENV);
afterAll(() => {
  for (const [name, value] of saved) {
    if (value === undefined) delete process.env[name];
    else process.env[name] = value;
  }
});

const ISSUER = `${CLOUD}/api/auth`;
const METHODS = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

// The app's own request handler, so each request goes through route dispatch the way the server sends it.
const app = createStartHandler(defaultStreamHandler);
const send = (path: string, init: RequestInit = {}, host = CLOUD) =>
  app(new Request(`${host}${path}`, { ...init, headers: { accept: "application/json", ...init.headers } }));

const AT_EITHER_HOST = [CLOUD, ALIAS].flatMap((host) => [[host, "/mcp"], [host, ""]] as const);

it.each(AT_EITHER_HOST)(
  "a Self-hosted Cloud asked at %s names its own /mcp and authorization server at /.well-known/oauth-protected-resource%s",
  async (host, suffix) => {
    const response = await send(`/.well-known/oauth-protected-resource${suffix}`, {}, host);
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({ resource: `${CLOUD}/mcp`, authorization_servers: [ISSUER] });
  },
  30_000,
);

it.each(AT_EITHER_HOST.map(([host, suffix]) => [host, suffix === "" ? "" : "/api/auth"] as const))(
  "a Self-hosted Cloud asked at %s names every authorization server endpoint under its issuer at /.well-known/oauth-authorization-server%s",
  async (host, suffix) => {
    const response = await send(`/.well-known/oauth-authorization-server${suffix}`, {}, host);
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({
      issuer: ISSUER,
      authorization_endpoint: `${ISSUER}/oauth2/authorize`,
      token_endpoint: `${ISSUER}/oauth2/token`,
      registration_endpoint: `${ISSUER}/oauth2/register`,
      jwks_uri: `${ISSUER}/jwks`,
    });
  },
  30_000,
);

it("a Self-hosted Cloud challenges an agent without a token on /mcp toward its own metadata", async () => {
  const response = await send("/mcp", {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json, text/event-stream" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list", params: {} }),
  });
  expect(response.status).toBe(401);
  expect(response.headers.get("www-authenticate")).toContain(`${CLOUD}/.well-known/oauth-protected-resource/mcp`);
}, 30_000);

it.each(METHODS)("a Self-hosted Cloud answers %s /.well-known/mcp-registry-auth with a 404", async (method) => {
  expect((await send("/.well-known/mcp-registry-auth", { method })).status).toBe(404);
}, 30_000);
