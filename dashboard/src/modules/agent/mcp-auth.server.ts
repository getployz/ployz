import { AsyncLocalStorage } from "node:async_hooks";
import { createHash } from "node:crypto";
import { createCimdClientDiscovery } from "@better-auth/cimd";
import { fetchClientMetadataResource } from "@better-auth/cimd/node";
import { defineRequestState } from "@better-auth/core/context";
import { mcp } from "@better-auth/mcp";
import { type ClientDiscovery, extendOAuthProvider, getOAuthProviderApi, type OAuthClaimExtensionInput } from "@better-auth/oauth-provider";
import type { BetterAuthPlugin } from "better-auth";
import { APIError, createAuthMiddleware } from "better-auth/api";
import { jwt } from "better-auth/plugins";
import { Context, Option, Schema } from "effect";

export const MCP_SCOPES = ["ployz", "offline_access"] as const;

export const ClientMetadataFetch = Context.Reference<{ readonly fetch: typeof fetchClientMetadataResource }>("ployz/ClientMetadataFetch", {
  defaultValue: () => ({ fetch: fetchClientMetadataResource }),
});
const CONNECT_PAGE = "/connect";

export const mcpEndpoints = (appUrl: URL) => ({
  issuer: new URL("/api/auth", appUrl).href,
  resource: new URL("/mcp", appUrl).href,
  jwks: new URL("/api/auth/jwks", appUrl).href,
});

/** better-auth's MCP plugin refuses a resource on plain HTTP unless its host is loopback, so such a Cloud serves no `/mcp`. */
export const mcpServable = (appUrl: URL) =>
  appUrl.protocol === "https:" || (appUrl.protocol === "http:" && (["localhost", "[::1]"].includes(appUrl.hostname) || /^127(\.\d+){3}$/.test(appUrl.hostname)));

export type ConsentChoice = { readonly userId: string; readonly sessionId: string; readonly organizationId: string };
const consentChoice = new AsyncLocalStorage<ConsentChoice>();
export const withConsentChoice = <A>(choice: ConsentChoice, run: () => Promise<A>) => consentChoice.run(choice, run);
const chosenOrganization = ({ user, session }: { user: { id: string }; session: { id: string } }) => {
  const choice = consentChoice.getStore();
  return choice !== undefined && choice.userId === user.id && choice.sessionId === session.id ? choice.organizationId : undefined;
};

type Adapter = Parameters<Parameters<typeof createAuthMiddleware>[0]>[0]["context"]["adapter"];
type Grant = { readonly clientId: string; readonly userId: string; readonly referenceId: string };
type Consent = { readonly id: string; readonly createdAt: Date };

/** The consent standing for this client, user and Organization, which is the grant any new token mints under. */
const currentConsent = (adapter: Adapter, grant: Grant) =>
  adapter.findOne<Consent>({
    model: "oauthConsent",
    where: [
      { field: "clientId", value: grant.clientId },
      { field: "userId", value: grant.userId },
      { field: "referenceId", value: grant.referenceId },
    ],
  });

const revoked = () => new APIError("BAD_REQUEST", { error: "invalid_grant", error_description: "the connection was revoked" });

/**
 * The grant a token request may mint under, bound by the `/oauth2/token` before hook. better-auth merges a hook's
 * returned `context` onto the endpoint context, and the provider hands that same context to claim extensions, so the
 * binding travels with the request and nothing else.
 */
const BOUND_GRANT = "ployzBoundGrant";
const BoundGrant = Schema.Struct({ [BOUND_GRANT]: Schema.String });
const boundGrant = (ctx: OAuthClaimExtensionInput["ctx"]) =>
  Option.map(Schema.decodeUnknownOption(BoundGrant)(ctx), (bound) => bound[BOUND_GRANT]);

// The consent row's id names the grant, so revoking it and connecting again yields a new id the old token can't carry.
// A request mints only under the grant the hook bound to its credential. A request the hook bound nothing for mints
// nothing: for the code and refresh grants that means no credential row stood, which the provider refuses first anyway,
// and this Cloud issues no other token with a user and Organization behind it.
// A grant every browser of which was signed out mints nothing either, so the agent hears it was revoked when it refreshes.
const grantClaims = (signedIn: GrantSignedIn) => async ({ ctx, user, client, referenceId }: OAuthClaimExtensionInput) => {
  if (user === undefined || user === null || referenceId === undefined) return {};
  const bound = boundGrant(ctx);
  if (Option.isNone(bound)) throw revoked();
  const consent = await currentConsent(ctx.context.adapter, { clientId: client.clientId, userId: user.id, referenceId });
  if (consent === null || consent.id !== bound.value || !(await signedIn(consent.id))) throw revoked();
  return { org: referenceId, grant: consent.id };
};

// better-auth stores codes and refresh tokens as their SHA-256, base64url without padding.
const stored = (token: string) => createHash("sha256").update(token).digest("base64url");
const seconds = (at: Date | string) => Math.floor(new Date(at).getTime() / 1000);

type Credential = Grant & { readonly createdAt: Date };
const TokenRequest = Schema.Union([
  Schema.Struct({ grant_type: Schema.Literal("authorization_code"), code: Schema.String }),
  Schema.Struct({ grant_type: Schema.Literal("refresh_token"), refresh_token: Schema.String }),
]);
const PendingCode = Schema.Struct({
  createdAt: Schema.Date,
  value: Schema.fromJsonString(Schema.Struct({
    userId: Schema.String,
    query: Schema.Struct({ client_id: Schema.String }),
    referenceId: Schema.String,
  })),
});
const Addressed = Schema.Struct({ resource: Schema.Union([Schema.String, Schema.Array(Schema.String)]) });
const RefreshToken = Schema.Struct({ createdAt: Schema.Date, clientId: Schema.String, userId: Schema.String, referenceId: Schema.String });

/** The credential a token request presents, as the row better-auth will read it from, or nothing when there's no such row to bind. */
const presented = async (adapter: Adapter, request: typeof TokenRequest.Type): Promise<Credential | undefined> => {
  if (request.grant_type === "authorization_code") {
    const row = await adapter.findOne({ model: "verification", where: [{ field: "identifier", value: stored(request.code) }] });
    const code = Schema.decodeUnknownOption(PendingCode)(row);
    if (Option.isNone(code)) return undefined;
    const { createdAt, value } = code.value;
    return { createdAt, clientId: value.query.client_id, userId: value.userId, referenceId: value.referenceId };
  }
  const row = await adapter.findOne({ model: "oauthRefreshToken", where: [{ field: "token", value: stored(request.refresh_token) }] });
  return Option.getOrUndefined(Schema.decodeUnknownOption(RefreshToken)(row));
};

const OFFLINE_ACCESS = "offline_access";
const ScopedAuthorize = Schema.Struct({ response_type: Schema.Literal("code"), client_id: Schema.String, scope: Schema.String });
const ClientScopes = Schema.Struct({ scopes: Schema.NullOr(Schema.Array(Schema.String)) });

/**
 * The MCP spec keeps `offline_access` out of the resource's challenge and metadata and leaves refresh tokens to the
 * authorization server, so a client that requests exactly the challenged scope (Glama does) never asks for one. A
 * connection lasts until it's disconnected or the browser it was made in signs out, so every client allowed `offline_access` is asked for
 * it and gets a refresh token rather than an hour of access.
 *
 * Only the client's own authorize request is widened. Consent and sign-in re-run authorize with the query `/connect`
 * signed, and widening that would ask for more than the consent just given and send the person back to `/connect`.
 */
const askForRefresh: BetterAuthPlugin = {
  id: "ployz-ask-for-refresh",
  hooks: {
    before: [
      {
        matcher: (ctx) => ctx.path === "/oauth2/authorize" && ctx.request !== undefined && new URL(ctx.request.url).pathname.endsWith("/oauth2/authorize"),
        handler: createAuthMiddleware(async (ctx) => {
          const [source, params] = ctx.method === "POST" ? ["body", ctx.body] as const : ["query", ctx.query] as const;
          const asked = Schema.decodeUnknownOption(ScopedAuthorize)(params);
          if (Option.isNone(asked)) return;
          const scopes = asked.value.scope.split(" ").filter((scope) => scope !== "");
          if (scopes.includes(OFFLINE_ACCESS)) return;
          const provider = ctx.context.getPlugin("oauth-provider");
          if (provider === null) return;
          const row = await getOAuthProviderApi(ctx, provider.options).getClient(asked.value.client_id);
          const client = Schema.decodeUnknownOption(ClientScopes)(row);
          if (!Option.exists(client, ({ scopes: allowed }) => (allowed ?? MCP_SCOPES).includes(OFFLINE_ACCESS))) return;
          return { context: { [source]: { ...params, scope: [...scopes, OFFLINE_ACCESS].join(" ") } } };
        }),
      },
    ],
  },
};

// Consent ids are UUIDs. The endpoint looks any other id up in a uuid column and fails with a 500, so it's a 404 here.
const isConsentId = Schema.is(Schema.String.check(Schema.isUUID()));
const DeleteConsent = Schema.Struct({ id: Schema.String });

/**
 * Every credential belongs to the grant that stood when it was made. Disconnecting deletes that consent, and connecting
 * again makes a newer one, so a code or refresh token older than the current consent is from a revoked grant and mints
 * nothing. Timestamps are whole seconds, so only a strictly older credential is refused. The consent that passes is
 * bound to the request, so a disconnect and reconnect while the request is in flight can't hand it the newer grant.
 *
 * The binding is enforced where the provider resolves access token claims, which it does only for a JWT, and it mints
 * a JWT only for a request that names a resource. So a request must name the MCP resource, as the MCP spec has every
 * client do, or a resourceless one would mint an opaque token and a refresh row that skipped the binding. Every token
 * request is checked, before its grant is read, because the provider reads the grant more loosely than this hook does.
 */
const bindCredentialsToGrant = (resource: string): BetterAuthPlugin => ({
  id: "ployz-bind-credentials-to-grant",
  hooks: {
    before: [
      {
        matcher: (ctx) => ctx.path === "/oauth2/token",
        handler: createAuthMiddleware(async (ctx) => {
          const addressed = Schema.decodeUnknownOption(Addressed)(ctx.body);
          if (!Option.exists(addressed, (named) => [named.resource].flat().includes(resource))) {
            throw new APIError("BAD_REQUEST", { error: "invalid_target", error_description: `a token is only issued for ${resource}` });
          }
          const request = Schema.decodeUnknownOption(TokenRequest)(ctx.body);
          if (Option.isNone(request)) return;
          const credential = await presented(ctx.context.adapter, request.value);
          if (credential === undefined) return;
          const consent = await currentConsent(ctx.context.adapter, credential);
          if (consent === null || seconds(credential.createdAt) < seconds(consent.createdAt)) throw revoked();
          return { context: { [BOUND_GRANT]: consent.id } };
        }),
      },
      {
        matcher: (ctx) => ctx.path === "/oauth2/delete-consent",
        handler: createAuthMiddleware(async (ctx) => {
          const asked = Schema.decodeUnknownOption(DeleteConsent)(ctx.body);
          if (Option.isSome(asked) && !isConsentId(asked.value.id)) {
            throw new APIError("NOT_FOUND", { error: "not_found", error_description: "no consent" });
          }
        }),
      },
    ],
  },
});

/**
 * better-auth fetches a client's `backchannel_logout_uri` and `jwks_uri` with plain `fetch`, after a hostname check that
 * resolves no DNS, so a client registered with either could reach a private service from Cloud. No MCP client needs them.
 */
const SERVER_FETCHED = ["backchannel_logout_uri", "jwks_uri"] as const;
const ServerFetched = Schema.Struct({ backchannel_logout_uri: Schema.optional(Schema.Unknown), jwks_uri: Schema.optional(Schema.Unknown) });
const ClientUpdate = Schema.Struct({ update: ServerFetched });
const CLIENT_WRITES = new Set(["/oauth2/register", "/oauth2/create-client", "/oauth2/update-client"]);
const refuseServerFetchedUrls: BetterAuthPlugin = {
  id: "ployz-refuse-server-fetched-urls",
  hooks: {
    before: [
      {
        matcher: (ctx) => CLIENT_WRITES.has(ctx.path ?? ""),
        handler: createAuthMiddleware(async (ctx) => {
          const metadata = ctx.path === "/oauth2/update-client"
            ? Option.map(Schema.decodeUnknownOption(ClientUpdate)(ctx.body), (body) => body.update)
            : Schema.decodeUnknownOption(ServerFetched)(ctx.body);
          const field = SERVER_FETCHED.find((name) => Option.exists(metadata, (fields) => fields[name] !== undefined));
          if (field === undefined) return;
          throw new APIError("BAD_REQUEST", { error: "invalid_client_metadata", error_description: `${field} isn't supported` });
        }),
      },
    ],
  },
};

/** Whether a browser that allowed consent `consentId` is still signed in. */
type GrantSignedIn = (consentId: string) => Promise<boolean>;

type Resolved = ReturnType<ClientDiscovery["resolve"]>;
const resolvedThisRequest = defineRequestState(() => new Map<string, Resolved>());

const metadataDocuments = (fetch: typeof fetchClientMetadataResource): BetterAuthPlugin => {
  const discovery = createCimdClientDiscovery({ fetchClientMetadataResource: fetch, metadataProfile: "mcp-2026-07-28" });
  const clientDiscovery: ClientDiscovery = {
    ...discovery,
    resolve: async (ctx, clientId, existing) => {
      const resolved = await resolvedThisRequest.get();
      const first = resolved.get(clientId) ?? discovery.resolve(ctx, clientId, existing);
      resolved.set(clientId, first);
      return first;
    },
  };
  return {
    id: "cimd",
    init: (ctx) => {
      extendOAuthProvider(ctx, { clientDiscovery });
    },
  };
};

export const mcpPlugins = (appUrl: URL, signedIn: GrantSignedIn, metadataFetch: typeof fetchClientMetadataResource) => {
  const { issuer, resource } = mcpEndpoints(appUrl);
  return [
    jwt({ jwt: { issuer }, disableSettingJwtHeader: true }),
    mcp({
      resource,
      scopes: [...MCP_SCOPES],
      loginPage: CONNECT_PAGE,
      consentPage: CONNECT_PAGE,
      allowDynamicClientRegistration: true,
      allowUnauthenticatedClientRegistration: true,
      accessTokenExpiresIn: 60 * 60,
      postLogin: {
        page: CONNECT_PAGE,
        shouldRedirect: (context) => chosenOrganization(context) === undefined,
        consentReferenceId: chosenOrganization,
      },
      extensions: [{ claims: { accessToken: grantClaims(signedIn) } }],
    }),
    metadataDocuments(metadataFetch),
    bindCredentialsToGrant(resource),
    refuseServerFetchedUrls,
    askForRefresh,
  ];
};
