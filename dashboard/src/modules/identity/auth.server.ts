import "@tanstack/react-start/server-only";
import { runWithRequestState } from "@better-auth/core/context";
import { CLIENT_ID } from "@ployz/sdk/cloud-contract";
import { drizzleAdapter } from "@better-auth/drizzle-adapter";
import { createMcpProtectedRequestHandler } from "@better-auth/mcp";
import { verifyOAuthQueryParams } from "@better-auth/oauth-provider";
import { polar, portal, webhooks } from "@polar-sh/better-auth";
import { betterAuth, type BetterAuthPlugin } from "better-auth";
import { addOAuthServerContext, APIError, createAuthMiddleware, getOAuthState, getSessionFromCtx } from "better-auth/api";
import { createDpopReplayStore } from "better-auth/oauth2";
import {
  bearer,
  deviceAuthorization,
  organization as organizationPlugin,
} from "better-auth/plugins";
import { tanstackStartCookies } from "better-auth/tanstack-start";
import { eq } from "drizzle-orm";
import { Context, Data, Effect, Layer, Option, Redacted, Schema } from "effect";
import { createHmac } from "node:crypto";
import { sessionAdditionalFields, userAdditionalFields } from "#/auth/session-fields";
import { getBetterAuthUrlConfig } from "#/auth/trusted-origins";
import { account, deviceCode, session, user, verification } from "#/modules/identity/tables";
import { invitation, member, organization } from "#/modules/organization/tables";
import {
  jwks,
  oauthAccessToken,
  oauthClient,
  oauthClientAssertion,
  oauthClientResource,
  oauthConsent,
  oauthRefreshToken,
  oauthResource,
  rateLimit,
} from "#/modules/identity/oauth-tables";
import { organizationBillingSyncRequested } from "#/modules/billing/billing.events";
import {
  billingSyncsFromCustomerStatePayload,
  billingSyncsFromSubscriptionPayload,
} from "#/modules/billing/polar-events";
import {
  InngestClient,
  sendInngestEvent,
} from "#/modules/inngest/client";
import {
  ensurePersonalOrganizationForUser,
  getFirstOrganizationIdForUser,
  getOrganizationSlugById,
} from "#/modules/organization/organization-state.server";
import type { PersonalOrganizationUser } from "#/modules/organization/organization-state";
import { takeDeviceOrganization } from "#/modules/identity/device-organization.server";
import { Actor, type SessionActor } from "#/modules/identity/actor";
import { bindDeviceOrganization } from "#/modules/identity/device-organization.server";
import { grantActs, signOutSessionAgents, withAgentGrants } from "#/modules/identity/session-agents.server";
import { bindClaimSignInOrganization, claimSecretHashOf } from "#/modules/sandbox/claim-sign-in.server";
import { Polar } from "#/modules/billing/polar-provider.server";
import { recordSignUp } from "#/modules/analytics/posthog.server";
import { makePolarCore } from "#/modules/billing/polar-api";
import { asString } from "#/lib/json";
import { ClientMetadataFetch, type ConsentChoice, MCP_SCOPES, mcpEndpoints, mcpPlugins, mcpServable, withConsentChoice } from "#/modules/agent/mcp-auth.server";
import { AppConfig } from "#/server/config.server";
import { BetterAuthDatabase, Database } from "#/server/database.server";
import { RequestScope } from "#/server/request-scope.server";
import { runRedactedLog } from "#/server/log-redaction";
import { Unauthorized } from "#/server/public-error";

export class AuthenticationUnavailable extends Data.TaggedError(
  "AuthenticationUnavailable",
)<{ readonly cause: unknown }> {
  readonly publicErrorCategory = "internal" as const;
}

const AuthSession = Schema.Struct({
  session: Schema.Struct({
    id: Schema.String,
    userId: Schema.String,
    activeOrganizationId: Schema.optionalKey(Schema.NullOr(Schema.String)),
    activeOrganizationSlug: Schema.optionalKey(Schema.NullOr(Schema.String)),
  }),
  user: Schema.Struct({
    id: Schema.String,
    email: Schema.String,
    name: Schema.String,
    image: Schema.optionalKey(Schema.NullOr(Schema.String)),
    openStartedDeployments: Schema.optionalKey(Schema.Boolean),
    isAnonymous: Schema.optionalKey(Schema.NullOr(Schema.Boolean)),
  }),
});

export type AuthSession = typeof AuthSession.Type;

export interface AuthService {
  readonly handler: (
    request: Request,
  ) => Effect.Effect<Response, AuthenticationUnavailable>;
  /**
   * The browser's session cookie; with `bearer`, a `ployz login` session token in `Authorization` too. Only a `ployz`
   * API request passes `bearer`, so a session token never signs in as the dashboard.
   */
  readonly getSession: (
    headers: Headers,
    accepts?: { readonly bearer: true },
  ) => Effect.Effect<
    AuthSession | null,
    AuthenticationUnavailable | Schema.SchemaError
  >;
  readonly signInGithub: (
    headers: Headers,
    callbackURL: string,
    errorCallbackURL?: string,
  ) => Effect.Effect<Response, AuthenticationUnavailable>;
  /** The person behind the browser session. An agent's anonymous user never acts through one, so it is signed out here. */
  readonly resolveActor: (
    headers: Headers,
  ) => Effect.Effect<
    SessionActor,
    Unauthorized | AuthenticationUnavailable | Schema.SchemaError
  >;
  /** Whether sign-in trusts `origin`: the app's own, `BETTER_AUTH_TRUSTED_ORIGINS`, and localhost outside production. */
  readonly isTrustedOrigin: (origin: string) => Effect.Effect<boolean, AuthenticationUnavailable>;
  readonly mcp: RemoteMcpAuth | null;
}

type ProtectedHandler = Parameters<typeof createMcpProtectedRequestHandler>[1];

export interface RemoteMcpAuth {
  /** Verifies the request's access token, then answers with `handler`; a missing or bad token gets the challenge. */
  readonly protect: (
    request: Request,
    handler: ProtectedHandler,
  ) => Effect.Effect<Response, AuthenticationUnavailable>;
  /** Whether better-auth signed `oauthQuery` and it hasn't expired, the check consent makes before it grants. */
  readonly signed: (oauthQuery: string) => Effect.Effect<boolean, AuthenticationUnavailable>;
  /** Accepts or denies the authorization request `oauthQuery` names, binding the grant to `choice`'s Organization. */
  readonly consent: (
    headers: Headers,
    input: { readonly oauthQuery: string; readonly accept: boolean },
    choice: ConsentChoice,
  ) => Effect.Effect<{ readonly redirect: boolean; readonly url: string }, AuthenticationUnavailable>;
}

export class Auth extends Context.Service<Auth, AuthService>()("ployz/Auth") {}

const ORGANIZATION_USE_PATH = "/organization/set-active";

const AuthSchema = {
  account,
  deviceCode,
  invitation,
  jwks,
  member,
  oauthAccessToken,
  oauthClient,
  oauthClientAssertion,
  oauthClientResource,
  oauthConsent,
  oauthRefreshToken,
  oauthResource,
  organization,
  rateLimit,
  session,
  user,
  verification,
};

const BEARER = /^bearer /i;

/**
 * A `ployz` session token signs in only `ployz`, so nothing answering it sets the session cookie, or `bearer`'s copy of
 * it in `set-auth-token`, that would sign a browser into the dashboard. Runs before `bearer` and the cookie plugin.
 */
const bearerSetsNoCookie = {
  id: "bearer-sets-no-cookie",
  hooks: {
    after: [{
      matcher: (context) =>
        BEARER.test(context.request?.headers.get("authorization") ?? context.headers?.get("authorization") ?? ""),
      handler: createAuthMiddleware(async (context) => {
        context.context.responseHeaders?.delete("set-cookie");
      }),
    }],
  },
} satisfies BetterAuthPlugin;

/**
 * A GitHub sign-in the claim page started carries its claim secret's hash in the server-signed OAuth state, so the
 * sign-up it ends in can bind the Organization it made to that claim. The callback URL alone is client-supplied.
 */
const decodeCallbackURL = Schema.decodeUnknownOption(Schema.Struct({ callbackURL: Schema.String }));
const decodeClaimSignInContext = Schema.decodeUnknownOption(Schema.Struct({ claimSecretHash: Schema.String }));

/**
 * better-auth keeps per-request state in AsyncLocalStorage and reuses any store it inherits. A pooled database
 * connection resumes fibers in the context it was opened in, so without a fresh store one request can inherit
 * another's, OAuth state included.
 */
const isolated = async <A>(run: () => Promise<A>): Promise<A> => await runWithRequestState(new WeakMap(), run);

const claimSignInContext = {
  id: "claim-sign-in-context",
  hooks: {
    before: [{
      matcher: (context) => context.path === "/sign-in/social",
      handler: createAuthMiddleware(async (context) => {
        const claimSecretHash = Option.match(decodeCallbackURL(context.body), {
          onNone: () => null,
          onSome: (body) => claimSecretHashOf(body.callbackURL),
        });
        if (claimSecretHash !== null) await addOAuthServerContext({ claimSecretHash });
      }),
    }],
  },
} satisfies BetterAuthPlugin;

const NO_PROVIDER_TOKENS = {
  accessToken: null,
  refreshToken: null,
  idToken: null,
  accessTokenExpiresAt: null,
  refreshTokenExpiresAt: null,
} as const;

const DEVICE_TOKEN_PATH = "/device/token";
/** The routes a member signs a browser out through, which disconnect even a session that has already lapsed. */
const SIGN_OUT_PATHS: ReadonlySet<string> = new Set(["/sign-out", "/revoke-session", "/revoke-sessions", "/revoke-other-sessions", "/oauth2/end-session"]);
const signsOut = (ending: { readonly expiresAt: Date }, context: { readonly path?: string } | null | undefined) =>
  ending.expiresAt > new Date() || SIGN_OUT_PATHS.has(context?.path ?? "");
const decodeDeviceToken = Schema.decodeUnknownOption(Schema.Struct({ device_code: Schema.String }));
const decodeDeviceGrant = Schema.decodeUnknownOption(Schema.Struct({ access_token: Schema.String }), { onExcessProperty: "preserve" });
const decodeDeviceApproval = Schema.decodeUnknownOption(
  Schema.Struct({ userCode: Schema.String, organizationId: Schema.String }),
);

/** False when the approver is not a member of the Organization. */
type BindDeviceOrganization = (userId: string, userCode: string, organizationId: string) => Promise<boolean>;

/**
 * The `/device` page sends the Organization it named with its approval, so the `ployz login` session redeeming the
 * code starts in that one. Bound before better-auth marks the code approved, so no redemption can miss it.
 */
const deviceOrganizationBinding = (bind: BindDeviceOrganization) => ({
  id: "device-organization-binding",
  hooks: {
    before: [{
      matcher: (context) => context.path === "/device/approve",
      handler: createAuthMiddleware(async (context) => {
        const approver = await getSessionFromCtx(context);
        if (approver === null) return;
        // Every approve names its Organization and rewrites the binding, so one left by a failed approve never leaks.
        const approval = decodeDeviceApproval(context.body);
        if (Option.isNone(approval)) {
          throw new APIError("BAD_REQUEST", {
            error: "invalid_request",
            error_description: "Reload this page and approve again",
          });
        }
        const { userCode, organizationId } = approval.value;
        if (!(await bind(approver.user.id, userCode, organizationId))) {
          throw new APIError("FORBIDDEN", {
            error: "access_denied",
            error_description: "You are not a member of this Organization",
          });
        }
      }),
    }],
  },
}) satisfies BetterAuthPlugin;

/**
 * A session token with its HMAC under the auth secret, as the session cookie holds it. `bearer` takes only this form,
 * so a copy of the session table signs no one in without the secret.
 */
export const signedSessionToken = (token: string, secret: string) =>
  `${token}.${createHmac("sha256", secret).update(token).digest("base64")}`;

/** better-auth grants a device the bare session token; `ployz login` stores the signed form `bearer` requires. */
const deviceGrantSigned = {
  id: "device-grant-signed",
  hooks: {
    after: [{
      matcher: (context) => context.path === DEVICE_TOKEN_PATH,
      handler: createAuthMiddleware(async (context) => {
        const grant = decodeDeviceGrant(context.context.returned);
        if (Option.isNone(grant)) return;
        return context.json({ ...grant.value, access_token: signedSessionToken(grant.value.access_token, context.context.secret) });
      }),
    }],
  },
} satisfies BetterAuthPlugin;

// better-auth >= 1.6.11 binds a code to the user whose `GET /device` claims it,
// so another signed-in user can neither approve nor deny it.
const cliSignInPlugins = (bind: BindDeviceOrganization) => [
  deviceAuthorization({
    verificationUri: "/device",
    validateClient: (clientId) => clientId === CLIENT_ID,
  }),
  deviceOrganizationBinding(bind),
  deviceGrantSigned,
  bearerSetsNoCookie,
  bearer({ requireSignature: true }),
];

function hostedPolarPlugin(
  config: Effect.Success<typeof AppConfig.make>,
  sendBillingEvents: {
    readonly subscription: (
      payload: Parameters<
        typeof billingSyncsFromSubscriptionPayload
      >[0],
    ) => Promise<void>;
    readonly customer: (
      payload: Parameters<
        typeof billingSyncsFromCustomerStatePayload
      >[0],
    ) => Promise<void>;
  },
) {
  if (config.polar.mode === "self_hosted") return null;
  const client = makePolarCore(config.polar);
  // Sign-up never calls Polar; checkout creates the customer.
  return polar({
    client,
    createCustomerOnSignUp: false,
    use: [
      portal({ returnUrl: new URL("/cloud", config.app.url).href }),
      webhooks({
        secret: Redacted.value(config.polar.webhookSecret),
        onSubscriptionCreated: sendBillingEvents.subscription,
        onSubscriptionUpdated: sendBillingEvents.subscription,
        onSubscriptionActive: sendBillingEvents.subscription,
        onSubscriptionCanceled: sendBillingEvents.subscription,
        onSubscriptionRevoked: sendBillingEvents.subscription,
        onSubscriptionUncanceled: sendBillingEvents.subscription,
        onCustomerStateChanged: sendBillingEvents.customer,
      }),
    ],
  });
}

const BETTER_AUTH_LOGS = {
  debug: Effect.logDebug,
  info: Effect.logInfo,
  warn: Effect.logWarning,
  error: Effect.logError,
} as const;

/**
 * Whether session cookies take the `__Secure-` prefix and `Secure`. Better Auth decides from NODE_ENV when the base URL
 * is dynamic, and a browser refuses such a cookie from a plain-http origin, so a self-hosted Cloud on http never kept
 * a session. Hosted Cloud always serves https, so a mistyped `APP_URL` never drops `Secure` there.
 */
const secureCookies = (appUrl: URL, hosted: boolean) => hosted || appUrl.protocol === "https:";

/**
 * Better Auth's message, then its values. Some callers pass an error as the message; kept a value, redaction can name
 * it by its kind. A value is a query's where clause, an error's message or stack as a string, or an error: only an
 * error is kept, for redaction to name.
 */
export function logBetterAuth(level: keyof typeof BETTER_AUTH_LOGS, ...log: unknown[]) {
  const [message, ...values] = log;
  const logged = values.map((value) => value instanceof Error ? value : "[redacted]");
  runRedactedLog(BETTER_AUTH_LOGS[level]("[Better Auth]", message, ...logged));
}

type SessionRecord = {
  id: string;
  userId: string;
  token?: string | null;
  activeOrganizationId?: string | null;
  activeOrganizationSlug?: string | null;
};

type SessionContext = {
  context: {
    internalAdapter: {
      findUserById(userId: string): Promise<PersonalOrganizationUser | null>;
      updateSession(
        token: string,
        session: {
          activeOrganizationId: string;
          activeOrganizationSlug: string | null;
        },
      ): Promise<SessionRecord | null>;
    };
  };
};

class WorkspaceAuthHookFailure extends Data.TaggedError(
  "WorkspaceAuthHookFailure",
)<{ readonly cause: unknown }> {}

const setActiveOrganizationForSession = Effect.fn(
  "Organization.setActiveOrganizationForSession",
)(function* (
  sessionRecord: SessionRecord,
  organizationId: string,
  ctx: SessionContext,
) {
  const organizationSlug = yield* getOrganizationSlugById(organizationId);

  const token = sessionRecord.token;
  if (token) {
    yield* Effect.tryPromise({
      try: () => ctx.context.internalAdapter.updateSession(token, {
        activeOrganizationId: organizationId,
        activeOrganizationSlug: organizationSlug,
      }),
      catch: (cause) => new WorkspaceAuthHookFailure({ cause }),
    });
    return;
  }

  const database = yield* Database;
  yield* database.drizzle
    .update(session)
    .set({
      activeOrganizationId: organizationId,
      activeOrganizationSlug: organizationSlug,
    })
    .where(eq(session.id, sessionRecord.id));
});

/**
 * A new session acts in an Organization from the start. A `ployz login` session redeeming `deviceCode` takes the one
 * the `/device` page named when it was approved; any other takes the user's first, made if they have none.
 */
const handleSessionCreated = Effect.fn("Organization.handleSessionCreated")(
function* (
  sessionRecord: SessionRecord,
  ctx: SessionContext | null,
  deviceCode: string | null,
) {
  if (!ctx || sessionRecord.activeOrganizationId) return;
  const approved = deviceCode === null ? null : yield* takeDeviceOrganization(deviceCode, sessionRecord.userId);
  let organizationId = approved ?? (yield* getFirstOrganizationIdForUser(sessionRecord.userId));
  if (!organizationId) {
    const user = yield* Effect.tryPromise({
      try: () => ctx.context.internalAdapter.findUserById(sessionRecord.userId),
      catch: (cause) => new WorkspaceAuthHookFailure({ cause }),
    });
    if (!user) return;
    organizationId = yield* ensurePersonalOrganizationForUser(user);
  }
  yield* setActiveOrganizationForSession(sessionRecord, organizationId, ctx);
});

const makeAuth = Effect.gen(function* () {
  const config = yield* AppConfig;
  const database = yield* BetterAuthDatabase;
  const metadataFetch = yield* ClientMetadataFetch;
  // better-auth hooks are Promise callbacks. Run them with this layer's
  // services (and its tracer, logger, and annotations) rather than a fresh
  // default runtime with services re-provided one by one.
  const runHook = Effect.runPromiseWith(
    yield* Effect.context<Database | Polar | InngestClient>(),
  );
  const publishBillingEvents = (events: ReadonlyArray<ReturnType<typeof organizationBillingSyncRequested.create>>) =>
    events.length === 0
      ? Promise.resolve()
      : runHook(sendInngestEvent(events));
  const url = getBetterAuthUrlConfig(
    config.app.url.href,
    config.auth.trustedOrigins,
    { trustLocalhost: config.nodeEnv !== "production" },
  );
  const polarPlugin = hostedPolarPlugin(config, {
    subscription: (payload) =>
      publishBillingEvents(
        billingSyncsFromSubscriptionPayload(payload),
      ),
    customer: (payload) =>
      publishBillingEvents(
        billingSyncsFromCustomerStatePayload(payload),
      ),
  });
  // Ployz owns invitations; the plugin's routes for them are closed, so it only needs to know the column it never writes.
  const organizations = organizationPlugin({
    schema: { invitation: { additionalFields: { tokenHash: { type: "string", required: true, input: false } } } },
  });
  const hosted = config.polar.mode !== "self_hosted";
  const servesMcp = mcpServable(config.app.url);
  const instance = betterAuth({
    secret: Redacted.value(config.auth.secret),
    baseURL: {
      allowedHosts: url.allowedHosts,
      fallback: url.fallbackURL,
      protocol: "auto",
    },
    database: drizzleAdapter(database.drizzle, {
      provider: "pg",
      schema: AuthSchema,
    }),
    trustedOrigins: url.trustedOrigins,
    // Every OAuth failure, a bad state included, lands on the sign-in page; a per-request errorCallbackURL misses those.
    // Better Auth would log an unexpected failure with its message, and a failed query's message holds its params.
    // Thrown, it reaches Cloud's boundary, which reports it redacted.
    onAPIError: { errorURL: "/auth", throw: true },
    logger: { log: logBetterAuth },
    // Its spans record a failed query's exception and message, params included, past Cloud's redacting tracer.
    experimental: { instrumentation: { enabled: false } },
    emailAndPassword: { enabled: config.nodeEnv !== "production" },
    socialProviders: {
      github: {
        clientId: config.github.clientId,
        clientSecret: Redacted.value(config.github.clientSecret),
      },
    },
    session: {
      additionalFields: sessionAdditionalFields,
    },
    user: {
      additionalFields: userAdditionalFields,
    },
    rateLimit: { storage: hosted ? "database" : "memory" },
    advanced: {
      database: { generateId: "uuid" },
      ipAddress: { ipAddressHeaders: config.auth.clientIpHeaders },
      useSecureCookies: secureCookies(config.app.url, hosted),
    },
    databaseHooks: {
      account: {
        create: { before: async (linked) => ({ data: { ...linked, ...NO_PROVIDER_TOKENS } }) },
        update: { before: async (linked) => ({ data: { ...linked, ...NO_PROVIDER_TOKENS } }) },
      },
      user: {
        create: {
          after: async (createdUser, context) => {
            // Read before the first database step: after it, the fiber resumes in the async context of whichever
            // connection answered, which can hold another request's state. Only the OAuth callback has just read its
            // state from the provider redirect; other sign-ups bind nothing.
            const claimSecretHash = context?.path.startsWith("/callback/") === true
              ? Option.match(decodeClaimSignInContext((await getOAuthState())?.serverContext), {
                onNone: () => null,
                onSome: (claim) => claim.claimSecretHash,
              })
              : null;
            await runHook(ensurePersonalOrganizationForUser(createdUser).pipe(
              Effect.tap((organizationId) => bindClaimSignInOrganization(createdUser.id, organizationId, claimSecretHash)),
              Effect.andThen(recordSignUp(createdUser)),
            ));
          },
        },
      },
      session: {
        create: {
          after: (createdSession, context) =>
            runHook(handleSessionCreated(
              createdSession,
              context,
              context?.path === DEVICE_TOKEN_PATH
                ? Option.getOrNull(Option.map(decodeDeviceToken(context.body), (body) => body.device_code))
                : null,
            )),
        },
        // A session ended while live, or by a sign-out route even once lapsed, signs its browser out. A lapsed session
        // better-auth clears as it reads it doesn't. Marked before the row goes, so a failed mark leaves the session
        // standing, and again after, for a link /connect wrote in between.
        delete: {
          before: async (ending, context) => {
            if (signsOut(ending, context)) await runHook(withAgentGrants(ending.userId, () => signOutSessionAgents(ending.userId, ending.id)));
          },
          after: async (ended, context) => {
            if (signsOut(ended, context)) await runHook(withAgentGrants(ended.userId, () => signOutSessionAgents(ended.userId, ended.id)));
          },
        },
        update: {
          async before(sessionRecord) {
            if (!("activeOrganizationId" in sessionRecord)) return;
            const activeOrganizationId = asString(
              sessionRecord["activeOrganizationId"],
            );
            return {
              data: {
                ...sessionRecord,
                activeOrganizationSlug: activeOrganizationId === null
                  ? null
                  : await runHook(getOrganizationSlugById(activeOrganizationId)),
              },
            };
          },
        },
      },
    },
    // Membership changes go through Ployz's role-gated operations, so the organization plugin's routes answer 404. Only
    // set-active stays: `ployz org use` moves its own session with it, and better-auth checks the membership.
    disabledPaths: Object.values(organizations.endpoints)
      .flatMap((endpoint) => endpoint.path === undefined || endpoint.path === ORGANIZATION_USE_PATH ? [] : [endpoint.path]),
    plugins: [
      organizations,
      ...cliSignInPlugins((userId, userCode, organizationId) =>
        runHook(bindDeviceOrganization(userId, userCode, organizationId))),
      claimSignInContext,
      ...(polarPlugin === null ? [] : [polarPlugin]),
      ...(servesMcp ? mcpPlugins(config.app.url, (consentId) => runHook(grantActs(consentId)), metadataFetch.fetch) : []),
      tanstackStartCookies(),
    ],
  });
  const context = yield* Effect.tryPromise({
    try: () => instance.$context,
    catch: (cause) => new AuthenticationUnavailable({ cause }),
  });
  const replayStore = createDpopReplayStore(context.internalAdapter);
  const endpoints = mcpEndpoints(config.app.url);
  const mcp: RemoteMcpAuth | null = servesMcp
    ? {
      protect: (request, handler) => Effect.tryPromise({
        try: () => createMcpProtectedRequestHandler({
          issuer: endpoints.issuer,
          audience: endpoints.resource,
          jwksUrl: endpoints.jwks,
          requiredScopes: [MCP_SCOPES[0]],
          dpop: { replayStore },
        }, handler)(request),
        catch: (cause) => new AuthenticationUnavailable({ cause }),
      }),
      signed: (oauthQuery) => Effect.tryPromise({
        try: () => verifyOAuthQueryParams(oauthQuery, Redacted.value(config.auth.secret)),
        catch: (cause) => new AuthenticationUnavailable({ cause }),
      }),
      consent: (headers, { oauthQuery, accept }, choice) => Effect.tryPromise({
        try: () => isolated(() => withConsentChoice(choice, () => instance.api.oauth2Consent({
          headers,
          request: new Request(`${endpoints.issuer}/oauth2/consent`, { method: "POST", headers }),
          asResponse: false,
          body: { accept, oauth_query: oauthQuery },
        }))),
        catch: (cause) => new AuthenticationUnavailable({ cause }),
      }),
    }
    : null;

  const lookUpSession = Effect.fn("Auth.getSession")(function* (signedIn: Headers) {
    const authSession = yield* Effect.tryPromise({
      try: () => isolated(() => instance.api.getSession({ headers: signedIn })),
      catch: (cause) => new AuthenticationUnavailable({ cause }),
    });
    if (authSession === null) return null;
    return yield* Schema.decodeUnknownEffect(AuthSession)(authSession);
  });

  /** Looked up once per request for the same credentials (`RequestScope`), never across requests. */
  const getSession = (headers: Headers, accepts?: { readonly bearer: true }) => {
    const signedIn = new Headers(headers);
    if (accepts?.bearer !== true) signedIn.delete("authorization");
    const credentials = `session\n${signedIn.get("cookie") ?? ""}\n${signedIn.get("authorization") ?? ""}`;
    return Effect.flatMap(RequestScope, (scope) => scope.once(credentials, lookUpSession(signedIn)));
  };

  return {
    handler: (request) => Effect.tryPromise({
      try: () => isolated(() => instance.handler(request)),
      catch: (cause) => new AuthenticationUnavailable({ cause }),
    }),
    getSession,
    signInGithub: (headers, callbackURL, errorCallbackURL) => Effect.tryPromise({
      try: () => isolated(() => instance.api.signInSocial({
        headers,
        body: { provider: "github", callbackURL, errorCallbackURL, newUserCallbackURL: callbackURL === "/cloud" ? "/cloud?welcome=true" : callbackURL },
        asResponse: true,
      })),
      catch: (cause) => new AuthenticationUnavailable({ cause }),
    }),
    resolveActor: Effect.fn("Auth.resolveActor")(function* (headers: Headers) {
      const authSession = yield* getSession(headers);
      if (authSession === null || authSession.user.isAnonymous === true) return yield* new Unauthorized();
      const actor = yield* Schema.decodeUnknownEffect(Actor)({
        userId: authSession.user.id,
      }, { onExcessProperty: "error" });
      return { ...actor, credential: { kind: "session", id: authSession.session.id } } satisfies SessionActor;
    }),
    isTrustedOrigin: (origin) => Effect.tryPromise({
      try: async () => (await instance.$context).isTrustedOrigin(origin),
      catch: (cause) => new AuthenticationUnavailable({ cause }),
    }),
    mcp,
  } satisfies AuthService;
});

export const AuthLive = Layer.effect(Auth, makeAuth);
