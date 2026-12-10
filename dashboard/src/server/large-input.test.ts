import { readFileSync } from "node:fs";
import { createClientRpc } from "@tanstack/react-start/client-rpc";
import { runWithStartContext } from "@tanstack/start-storage-context";
import type { TemplateSpec } from "@ployz/sdk";
import { expect, it } from "vitest";
import { listStrayNamespacesServerFn } from "#/modules/machines/namespace-cleanup.functions";
import { templatePlanQuery } from "#/modules/config-store/store-view.queries";
import { readStoreViewServerFn } from "#/modules/config-store/store.functions";

const n8n: TemplateSpec = JSON.parse(readFileSync(new URL("../../../templates/fixture/templates/n8n/3.json", import.meta.url), "utf8"));
const services = Array.from({ length: 8 }, (_, index) => n8n.services.map((service) => ({ ...service, key: `${service.key}-${index}` }))).flat();
const query = templatePlanQuery({
  environment: { project: "shop", environment: "production" },
  spec: { ...n8n, services },
  inputs: {},
  secretInputsProvided: [],
  domains: {},
});
const namespaces = Array.from({ length: 500 }, (_, index) => `shop-production-${index}-0123456789abcdef`);

it.each([
  { name: "a large template's plan", fn: readStoreViewServerFn, data: { organizationSlug: "acme", query }, last: "postgres-7" },
  { name: "many stray Namespaces", fn: listStrayNamespacesServerFn, data: { organizationSlug: "acme", namespaces }, last: namespaces.at(-1) },
])("sends $name in the body, not the URL", async ({ fn, data, last }) => {
  let request: { url: string; body: unknown } | undefined;
  const send = () => createClientRpc("fn")({
    method: fn.method,
    data,
    fetch: (url: RequestInfo | URL, init?: RequestInit) => {
      request = { url: String(url), body: init?.body };
      return Promise.reject(new Error("sent"));
    },
  });
  await runWithStartContext({
    getRouter: () => { throw new Error("No router."); },
    request: new Request("http://localhost"),
    startOptions: {},
    contextAfterGlobalMiddlewares: {},
    executedRequestMiddlewares: new Set(),
    handlerType: "serverFn",
  }, send).catch(() => undefined);

  expect(request?.url.length).toBeLessThan(1024);
  expect(String(request?.body)).toContain(last);
});
