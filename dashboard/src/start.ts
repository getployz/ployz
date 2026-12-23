import { createCsrfMiddleware, createIsomorphicFn, createMiddleware, createStart } from "@tanstack/react-start";
import { secretPagesOf } from "./lib/secret-pages";
import { serverFnFetch } from "./lib/server-fn-fetch";
import { createAppRouter } from "./router";
import { negotiatePageResponse } from "./server/content-negotiation";
import { secureHeaders } from "./server/security-headers";
import { unhandledRequestMiddleware } from "./server/unhandled-request";
import { installWebShutdown } from "./server/web-shutdown.server";

// Keep shutdown in the same SSR bundle and runtime as application requests.
createIsomorphicFn().server(() => installWebShutdown())();

let routerSecretPages: ((pathname: string) => boolean) | undefined;
const opensSecretPage = (pathname: string): boolean => (routerSecretPages ??= secretPagesOf(createAppRouter()))(pathname);

/** Names this response's scripts: the router stamps the nonce on each one it renders, and the policy runs no other. */
const securityHeadersMiddleware = createMiddleware().server(async ({ next }) => {
  const cspNonce = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))));
  const result = await next({ context: { cspNonce } });
  secureHeaders(result.response.headers, cspNonce);
  return result;
});

const negotiationMiddleware = createMiddleware().server(async ({ request, next, handlerType }) => {
  const result = await next();
  if (handlerType !== "router") return result;
  return negotiatePageResponse(request, result.response);
});

export const startInstance = createStart(() => ({
  requestMiddleware: [
    // Outermost, so error answers carry the headers too.
    securityHeadersMiddleware,
    unhandledRequestMiddleware(opensSecretPage),
    createCsrfMiddleware({ filter: (ctx) => ctx.handlerType === "serverFn" }),
    negotiationMiddleware,
  ],
  serverFns: { fetch: serverFnFetch },
}));
