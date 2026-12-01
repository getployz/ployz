import { createStartHandler, defaultStreamHandler } from "@tanstack/react-start/server";
import { afterAll, expect, it } from "vitest";
import { runAsSelfHostedCloud } from "#/test/config-environment";

runAsSelfHostedCloud();

const CLOUD = "https://cloud.example.test";
const savedAppUrl = process.env["APP_URL"];
process.env["APP_URL"] = CLOUD;
afterAll(() => {
  if (savedAppUrl === undefined) delete process.env["APP_URL"];
  else process.env["APP_URL"] = savedAppUrl;
});

const ISSUER = `${CLOUD}/api/auth`;
const METHODS = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

// The app's own request handler, so each request goes through route dispatch the way the server sends it.
const app = createStartHandler(defaultStreamHandler);
const send = (path: string, init: RequestInit = {}) =>
  app(new Request(`${CLOUD}${path}`, { ...init, headers: { accept: "application/json", ...init.headers } }));

it.each(["/.well-known/oauth-protected-resource/mcp", "/.well-known/oauth-protected-resource"])(
  "a Self-hosted Cloud names its own /mcp and authorization server at %s",
  async (path) => {
    const response = await send(path);
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({ resource: `${CLOUD}/mcp`, authorization_servers: [ISSUER] });
  },
  30_000,
);

it.each(["/.well-known/oauth-authorization-server/api/auth", "/.well-known/oauth-authorization-server"])(
  "a Self-hosted Cloud is its own authorization server at %s",
  async (path) => {
    const response = await send(path);
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({
      issuer: ISSUER,
      authorization_endpoint: `${ISSUER}/oauth2/authorize`,
      token_endpoint: `${ISSUER}/oauth2/token`,
      registration_endpoint: `${ISSUER}/oauth2/register`,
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
