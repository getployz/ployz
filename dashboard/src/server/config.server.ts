import "@tanstack/react-start/server-only";
import {
  Cause,
  Config,
  ConfigProvider,
  Context,
  Data,
  Effect,
  Exit,
  Layer,
  Option,
  Redacted,
  Result,
  Schema,
  SchemaIssue,
} from "effect";

const Uuid = Schema.String.check(Schema.isUUID());
const DEFAULT_POSTHOG_HOST = new URL("https://us.i.posthog.com");
export type GithubOrigins = { readonly api: string; readonly web: string; readonly codeload: string; readonly oidc: string };
const GITHUB_ORIGINS: GithubOrigins = {
  api: "https://api.github.com",
  web: "https://github.com",
  codeload: "https://codeload.github.com",
  oidc: "https://token.actions.githubusercontent.com",
};
const NonEmptySecret = Schema.Redacted(Schema.NonEmptyString);
/** An OAuth client ID as GitHub issues it, taken exactly: padding or other characters are refused, never trimmed. */
const GithubClientId = Schema.String.check(Schema.isPattern(/^[A-Za-z0-9._-]+$/));
const EncryptionSecret = Schema.Redacted(
  Schema.String.check(Schema.isMinLength(32)),
);

export type PolarConfiguration =
  | { readonly mode: "self_hosted" }
  | {
      readonly mode: "hosted";
      readonly accessToken: Redacted.Redacted<string>;
      readonly webhookSecret: Redacted.Redacted<string>;
      readonly server: "production" | "sandbox";
      readonly productId: string;
    };

/** PostShiba sends Cloud's email; null (every variable unset) is Off. */
export type MailConfiguration = {
  /** A verify lab's fake PostShiba; null sends to PostShiba. */
  readonly verifyOrigin: string | null;
  readonly apiKey: Redacted.Redacted<string>;
  readonly teamId: string;
  readonly clusterId: string;
  readonly from: string;
} | null;

export class InvalidConfiguration extends Data.TaggedError(
  "InvalidConfiguration",
)<{ readonly message: string }> {}

const optional = <A>(config: Config.Config<A>) =>
  Config.option(config).pipe(Config.map(Option.getOrUndefined));

const rawFields = {
  nodeEnv: Config.literals(["development", "test", "production"], "NODE_ENV").pipe(
    Config.withDefault("production"),
  ),
  databaseUrl: Config.url("DATABASE_URL"),
  appUrl: Config.url("APP_URL"),
  port: Config.port("PORT").pipe(Config.withDefault(3000)),
  betterAuthSecret: Config.schema(NonEmptySecret, "BETTER_AUTH_SECRET"),
  betterAuthTrustedOrigins: optional(
    Config.nonEmptyString("BETTER_AUTH_TRUSTED_ORIGINS"),
  ),
  // Railway injects this; its edge sets X-Real-IP to the client's address.
  railwayEnvironmentId: optional(Config.nonEmptyString("RAILWAY_ENVIRONMENT_ID")),
  githubClientId: Config.schema(GithubClientId, "GITHUB_CLIENT_ID"),
  githubClientSecret: Config.schema(NonEmptySecret, "GITHUB_CLIENT_SECRET"),
  githubAppId: Config.nonEmptyString("GITHUB_APP_ID"),
  githubAppPrivateKey: optional(Config.schema(NonEmptySecret, "GITHUB_APP_PRIVATE_KEY")),
  githubAppSlug: Config.nonEmptyString("GITHUB_APP_SLUG"),
  githubAppClientId: Config.schema(GithubClientId, "GITHUB_APP_CLIENT_ID"),
  githubAppClientSecret: optional(Config.schema(NonEmptySecret, "GITHUB_APP_CLIENT_SECRET")),
  githubMinterUrl: optional(Config.url("GITHUB_MINTER_URL")),
  githubMinterAccessKeyId: optional(Config.nonEmptyString("GITHUB_MINTER_ACCESS_KEY_ID")),
  githubMinterSecretAccessKey: optional(Config.schema(NonEmptySecret, "GITHUB_MINTER_SECRET_ACCESS_KEY")),
  verifyGithubMinterBearer: optional(Config.schema(NonEmptySecret, "PLOYZ_VERIFY_GITHUB_MINTER_BEARER")),
  githubAppWebhookSecret: Config.schema(
    NonEmptySecret,
    "GITHUB_APP_WEBHOOK_SECRET",
  ),
  verifyGithubOrigin: optional(Config.url("PLOYZ_VERIFY_GITHUB_ORIGIN")),
  verifyPostshibaOrigin: optional(Config.url("PLOYZ_VERIFY_POSTSHIBA_ORIGIN")),
  verifyMetrics: optional(Config.string("PLOYZ_VERIFY_METRICS")),
  verifyRuntime: optional(Config.string("PLOYZ_VERIFY_RUNTIME")),
  verifyAddFromGithub: optional(Config.string("PLOYZ_VERIFY_ADD_FROM_GITHUB")),
  verifyProbeAllow: optional(Config.string("PLOYZ_VERIFY_PROBE_ALLOW")),
  dialSampleN: optional(Config.string("PLOYZ_DIAL_SAMPLE_N")),
  polarAccessToken: optional(
    Config.schema(NonEmptySecret, "POLAR_ACCESS_TOKEN"),
  ),
  polarServer: Config.literals(["production", "sandbox"], "POLAR_SERVER").pipe(
    Config.withDefault("production"),
  ),
  polarWebhookSecret: optional(
    Config.schema(NonEmptySecret, "POLAR_WEBHOOK_SECRET"),
  ),
  polarProductId: optional(Config.schema(Uuid, "POLAR_PRODUCT_ID")),
  posthogKey: optional(Config.nonEmptyString("POSTHOG_KEY")),
  posthogHost: Config.url("POSTHOG_HOST").pipe(
    Config.withDefault(DEFAULT_POSTHOG_HOST),
  ),
  hostedDnsUrl: Config.url("PLOYZ_HOSTED_DNS_URL"),
  hostedDnsMintKey: optional(
    Config.schema(NonEmptySecret, "PLOYZ_HOSTED_DNS_MINT_KEY"),
  ),
  postshibaApiKey: optional(Config.schema(NonEmptySecret, "POSTSHIBA_API_KEY")),
  postshibaTeamId: optional(Config.nonEmptyString("POSTSHIBA_TEAM_ID")),
  postshibaClusterId: optional(Config.nonEmptyString("POSTSHIBA_CLUSTER_ID")),
  mailFrom: optional(Config.nonEmptyString("MAIL_FROM")),
  marketingOrigin: optional(Config.url("MARKETING_ORIGIN")),
  observeCollectorUrl: optional(Config.url("OBSERVE_COLLECTOR_URL")),
  // Compose sets this empty unless the observe profile's ClickHouse is on, so empty reads as unset.
  observeClickhouseUrl: Config.string("OBSERVE_CLICKHOUSE_URL").pipe(Config.withDefault("")),
  observeClickhouseUser: Config.nonEmptyString("CLICKHOUSE_USER").pipe(Config.withDefault("default")),
  observeClickhousePassword: Config.schema(Schema.Redacted(Schema.String), "CLICKHOUSE_PASSWORD").pipe(Config.withDefault(Redacted.make(""))),
  uptimeEnabled: Config.boolean("UPTIME_ENABLED").pipe(Config.withDefault(false)),
  analyticsEnabled: Config.boolean("ANALYTICS_ENABLED").pipe(Config.withDefault(false)),
  inngestEventKey: Config.schema(NonEmptySecret, "INNGEST_EVENT_KEY"),
  inngestSigningKey: Config.schema(NonEmptySecret, "INNGEST_SIGNING_KEY"),
  // The Inngest SDK also reads INNGEST_BASE_URL.
  inngestBaseUrl: Config.url("INNGEST_BASE_URL").pipe(Config.withDefault(new URL("https://api.inngest.com"))),
  encryptionSecret: Config.schema(EncryptionSecret, "APP_ENCRYPTION_SECRET"),
  supportStaffUserIds: optional(Config.nonEmptyString("PLOYZ_SUPPORT_STAFF_USER_IDS")),
  automaticUpgradeReleaseAgeHours: Config.schema(
    Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)),
    "AUTOMATIC_UPGRADE_RELEASE_AGE_HOURS",
  ).pipe(Config.withDefault(72)),
};
/**
 * Config.all stops at the first bad variable. Read every field once so one
 * ConfigError names all missing or malformed variables.
 */
const loadRawConfig = Effect.all(rawFields, { mode: "result" }).pipe(
  Effect.flatMap((results) => {
    const issues: Array<SchemaIssue.Issue> = [];
    for (const result of Object.values(results)) {
      if (result._tag === "Success") continue;
      const { cause } = result.failure;
      issues.push(
        Schema.isSchemaError(cause)
          ? cause.issue
          : new SchemaIssue.InvalidValue({ message: cause.message }),
      );
    }
    const [head, ...tail] = issues;
    return head === undefined
      ? Effect.fromResult(Result.all(results))
      : Effect.fail(
          new Config.ConfigError(
            new Schema.SchemaError(
              new SchemaIssue.Composite(Schema.Unknown.ast, [head, ...tail]),
            ),
          ),
        );
  }),
);

/** No Polar variables means a Self-hosted Cloud; a partial set is a mistake. */
const resolvePolarConfiguration = Effect.fn("Config.resolvePolar")(function* (
  input: Effect.Success<typeof loadRawConfig>,
) {
  const { polarAccessToken, polarWebhookSecret, polarProductId } = input;
  if (
    polarAccessToken === undefined &&
    polarWebhookSecret === undefined &&
    polarProductId === undefined
  ) {
    return { mode: "self_hosted" } as const;
  }
  if (
    polarAccessToken === undefined ||
    polarWebhookSecret === undefined ||
    polarProductId === undefined
  ) {
    return yield* new InvalidConfiguration({
      message:
        "Polar configuration must be entirely absent or include POLAR_ACCESS_TOKEN, POLAR_WEBHOOK_SECRET, and POLAR_PRODUCT_ID",
    });
  }
  return {
    mode: "hosted",
    accessToken: polarAccessToken,
    webhookSecret: polarWebhookSecret,
    server: input.polarServer,
    productId: polarProductId,
  } as const;
});

/** No mail variables means no email; a partial set is a mistake. */
const resolveMailConfiguration = Effect.fn("Config.resolveMail")(function* (
  input: Effect.Success<typeof loadRawConfig>,
) {
  const { postshibaApiKey: apiKey, postshibaTeamId: teamId, postshibaClusterId: clusterId, mailFrom: from } = input;
  if (apiKey === undefined && teamId === undefined && clusterId === undefined && from === undefined) {
    return null satisfies MailConfiguration;
  }
  if (apiKey === undefined || teamId === undefined || clusterId === undefined || from === undefined) {
    return yield* new InvalidConfiguration({
      message:
        "Mail configuration must be entirely absent or include POSTSHIBA_API_KEY, POSTSHIBA_TEAM_ID, POSTSHIBA_CLUSTER_ID, and MAIL_FROM",
    });
  }
  const origin = yield* resolveVerifyOrigin(input.nodeEnv, "PLOYZ_VERIFY_POSTSHIBA_ORIGIN", input.verifyPostshibaOrigin);
  return { verifyOrigin: origin ?? null, apiKey, teamId, clusterId, from } satisfies MailConfiguration;
});

const resolveVerifyOrigin = Effect.fn("Config.resolveVerifyOrigin")(function* (
  nodeEnv: Effect.Success<typeof loadRawConfig>["nodeEnv"],
  name: string,
  origin: URL | undefined,
) {
  if (origin === undefined) return undefined;
  if (nodeEnv === "production") {
    return yield* new InvalidConfiguration({ message: `${name} is for verify labs and is refused when NODE_ENV is production` });
  }
  const bare = `${origin.origin}/`;
  if ((origin.protocol !== "http:" && origin.protocol !== "https:") || origin.href !== bare) {
    return yield* new InvalidConfiguration({
      message: `${name} must be an http(s) origin with no path, query or credentials, like http://127.0.0.1:4555`,
    });
  }
  yield* Effect.logInfo(`${name} ${origin.origin}`);
  return origin.origin;
});

const resolveGithubOrigins = Effect.fn("Config.resolveGithubOrigins")(function* (
  input: Effect.Success<typeof loadRawConfig>,
) {
  const origin = yield* resolveVerifyOrigin(input.nodeEnv, "PLOYZ_VERIFY_GITHUB_ORIGIN", input.verifyGithubOrigin);
  if (origin === undefined) return GITHUB_ORIGINS;
  return { api: origin, web: origin, codeload: origin, oidc: origin } satisfies GithubOrigins;
});

/**
 * Who holds the GitHub App's private key and client secret. Local: this Cloud, as a Self-hosted Cloud does. Minter:
 * a service outside Cloud, which Cloud asks for read tokens and narrow operations, so Cloud's env holds neither.
 */
type GithubAuthorityConfiguration =
  | { readonly mode: "local"; readonly appPrivateKey: Redacted.Redacted<string>; readonly appClientSecret: Redacted.Redacted<string> }
  | { readonly mode: "minter"; readonly url: URL; readonly auth: GithubMinterAuth };

/** SigV4 for the Lambda Function URL; a bearer only for a verify lab's local minter. */
export type GithubMinterAuth =
  | { readonly kind: "sigv4"; readonly accessKeyId: string; readonly secretAccessKey: Redacted.Redacted<string>; readonly region: string }
  | { readonly kind: "bearer"; readonly token: Redacted.Redacted<string> };

/** An OAuth App's client ID: `Ov23…`, or 20 hex digits from before GitHub prefixed them. A GitHub App's is `Iv1.…` or `Iv23…`. */
const OAUTH_APP_CLIENT_ID = /^(Ov23[A-Za-z0-9]+|[0-9a-f]{20})$/;

const LAMBDA_FUNCTION_URL = /^[a-z0-9]+\.lambda-url\.([a-z0-9-]+)\.on\.aws$/;

const resolveGithubAuthority = Effect.fn("Config.resolveGithubAuthority")(function* (
  input: Effect.Success<typeof loadRawConfig>,
) {
  const invalid = (message: string) => new InvalidConfiguration({ message });
  const { githubMinterUrl: url, githubMinterAccessKeyId: accessKeyId, githubMinterSecretAccessKey: secretAccessKey } = input;
  const bearer = input.verifyGithubMinterBearer;
  if (url === undefined) {
    if (accessKeyId !== undefined || secretAccessKey !== undefined || bearer !== undefined) {
      return yield* invalid("GITHUB_MINTER_ACCESS_KEY_ID, GITHUB_MINTER_SECRET_ACCESS_KEY and PLOYZ_VERIFY_GITHUB_MINTER_BEARER need GITHUB_MINTER_URL");
    }
    if (input.githubAppPrivateKey === undefined || input.githubAppClientSecret === undefined) {
      return yield* invalid("GITHUB_APP_PRIVATE_KEY and GITHUB_APP_CLIENT_SECRET are required unless GITHUB_MINTER_URL is set");
    }
    return { mode: "local", appPrivateKey: input.githubAppPrivateKey, appClientSecret: input.githubAppClientSecret } satisfies GithubAuthorityConfiguration;
  }
  if (input.githubAppPrivateKey !== undefined || input.githubAppClientSecret !== undefined) {
    return yield* invalid("GITHUB_APP_PRIVATE_KEY and GITHUB_APP_CLIENT_SECRET must be unset when GITHUB_MINTER_URL is set: the minter holds them");
  }
  // Sign-in through the App's own client would put the App's client secret, and user tokens with the App's authority,
  // back in Cloud. Comparing against GITHUB_APP_CLIENT_ID trusts another value Cloud supplies, so sign-in's own ID must
  // have an OAuth App's shape, which no GitHub App client ID has.
  if (!OAUTH_APP_CLIENT_ID.test(input.githubClientId)) {
    return yield* invalid("GITHUB_CLIENT_ID must be a separate OAuth App's client ID (Ov23… or 20 hex digits) when GITHUB_MINTER_URL is set: sign-in can't use the GitHub App");
  }
  if (url.search !== "" || url.hash !== "" || url.username !== "" || url.password !== "" || url.pathname !== "/") {
    return yield* invalid("GITHUB_MINTER_URL must be an origin with no path, query or credentials");
  }
  if (bearer !== undefined) {
    if (accessKeyId !== undefined || secretAccessKey !== undefined) {
      return yield* invalid("Set GITHUB_MINTER_ACCESS_KEY_ID and GITHUB_MINTER_SECRET_ACCESS_KEY, or PLOYZ_VERIFY_GITHUB_MINTER_BEARER, not both");
    }
    if (input.nodeEnv === "production") {
      return yield* invalid("PLOYZ_VERIFY_GITHUB_MINTER_BEARER is for verify labs and is refused when NODE_ENV is production");
    }
    return { mode: "minter", url, auth: { kind: "bearer", token: bearer } } satisfies GithubAuthorityConfiguration;
  }
  if (accessKeyId === undefined || secretAccessKey === undefined) {
    return yield* invalid("GITHUB_MINTER_URL needs GITHUB_MINTER_ACCESS_KEY_ID and GITHUB_MINTER_SECRET_ACCESS_KEY");
  }
  const region = url.protocol === "https:" ? LAMBDA_FUNCTION_URL.exec(url.hostname)?.[1] : undefined;
  if (region === undefined) {
    return yield* invalid("GITHUB_MINTER_URL must be the minter's Lambda Function URL, like https://<id>.lambda-url.<region>.on.aws");
  }
  return { mode: "minter", url, auth: { kind: "sigv4", accessKeyId, secretAccessKey, region } } satisfies GithubAuthorityConfiguration;
});

/**
 * Switches for a verify lab, honored only by a dev server: the lab has no ClickHouse or Cluster of its own, and
 * probes its own address range. A production build holds them all off, whatever the environment says.
 */
const resolveVerify = (input: Effect.Success<typeof loadRawConfig>) =>
  import.meta.env.DEV
    ? { metrics: input.verifyMetrics === "1", runtime: input.verifyRuntime === "1" || input.verifyRuntime === "kin", runtimeFixture: input.verifyRuntime === "kin" ? "kin" as const : "shop" as const, probeAllow: input.verifyProbeAllow ?? "", addFromGithub: input.verifyAddFromGithub === "1" }
    : { metrics: false, runtime: false, runtimeFixture: "shop" as const, probeAllow: "", addFromGithub: false };

/** One dial in this many gets sampled timing; anything but a whole number from 1 to 10,000 is 100. */
const resolveDialSampleRate = (value: string | undefined) => {
  const rate = Number(value ?? 100);
  return Number.isSafeInteger(rate) && rate >= 1 && rate <= 10_000 ? rate : 100;
};

/** Comma-separated user ids, taken exactly: no email or domain matching. */
const parseUserIds = (value: string | undefined): ReadonlyArray<string> =>
  value === undefined ? [] : value.split(",").map((id) => id.trim()).filter((id) => id !== "");

const resolveObserveClickhouse = Effect.fn("Config.resolveObserveClickhouse")(function* (input: Effect.Success<typeof loadRawConfig>) {
  if (input.observeClickhouseUrl === "") return undefined;
  const url = yield* Effect.try({
    try: () => new URL(input.observeClickhouseUrl),
    catch: () => new InvalidConfiguration({ message: "OBSERVE_CLICKHOUSE_URL must be a URL like http://clickhouse:8123" }),
  });
  return { url, user: input.observeClickhouseUser, password: input.observeClickhousePassword };
});

const makeAppConfig = Effect.gen(function* () {
  const raw = yield* loadRawConfig;
  const observeClickhouse = yield* resolveObserveClickhouse(raw);
  const polar = yield* resolvePolarConfiguration(raw);
  const mail = yield* resolveMailConfiguration(raw);
  const githubOrigins = yield* resolveGithubOrigins(raw);
  const githubAuthority = yield* resolveGithubAuthority(raw);

  return {
    nodeEnv: raw.nodeEnv,
    app: { url: raw.appUrl, port: raw.port },
    database: { url: raw.databaseUrl },
    auth: {
      secret: raw.betterAuthSecret,
      trustedOrigins: raw.betterAuthTrustedOrigins,
      // Elsewhere better-auth's default: a single-address X-Forwarded-For.
      clientIpHeaders: raw.railwayEnvironmentId === undefined ? undefined : ["x-real-ip"],
    },
    github: {
      clientId: raw.githubClientId,
      clientSecret: raw.githubClientSecret,
      appId: raw.githubAppId,
      appSlug: raw.githubAppSlug,
      appClientId: raw.githubAppClientId,
      authority: githubAuthority,
      appWebhookSecret: raw.githubAppWebhookSecret,
      origins: githubOrigins,
    },
    polar,
    // Unset (Self-hosted Cloud): no product analytics. The project key is public; browsers send it too.
    posthog: raw.posthogKey === undefined
      ? null
      : { key: raw.posthogKey, host: raw.posthogHost.origin },
    mail,
    ployz: {
      hostedDnsUrl: raw.hostedDnsUrl,
      hostedDnsMintKey: raw.hostedDnsMintKey,
    },
    inngest: {
      eventKey: raw.inngestEventKey,
      signingKey: raw.inngestSigningKey,
      baseUrl: raw.inngestBaseUrl,
    },
    // Unset (Self-hosted Cloud): no marketing proxy; / sends signed-out visitors to /auth.
    marketingOrigin: raw.marketingOrigin,
    // Unset: Cloud keeps no logs, metrics or traces from Machines, and their OTLP posts get a 503.
    observeCollectorUrl: raw.observeCollectorUrl,
    // Unset: Cloud keeps no log or metric history to read, and the log viewer and Metrics page say so.
    observeClickhouse,
    // Unset (Self-hosted Cloud): no uptime checker runs, so the dashboard shows no uptime.
    uptimeEnabled: raw.uptimeEnabled,
    analyticsEnabled: polar.mode !== "self_hosted" || raw.analyticsEnabled,
    encryptionSecret: raw.encryptionSecret,
    verify: resolveVerify(raw),
    dialSampleRate: resolveDialSampleRate(raw.dialSampleN),
    // Ployz support exists only on Ployz-hosted Cloud: a Self-hosted Cloud never has staff, whatever the variable says.
    supportStaffUserIds: polar.mode === "self_hosted" ? [] : parseUserIds(raw.supportStaffUserIds),
    // Automatic Rollouts skip a release younger than this; 0 takes one as soon as it's out. Manual Upgrades never wait.
    automaticUpgradeReleaseAgeMs: raw.automaticUpgradeReleaseAgeHours * 60 * 60_000,
  } as const;
});

/** The startup report for an environment Cloud can't run with, naming each bad variable; undefined when it loads. */
export const startupConfigFailure = (env?: Record<string, string>): string | undefined => {
  const provider = ConfigProvider.fromEnv(env === undefined ? undefined : { env });
  const exit = Effect.runSyncExit(makeAppConfig.pipe(Effect.provideService(ConfigProvider.ConfigProvider, provider)));
  if (Exit.isSuccess(exit)) return undefined;
  const error = Cause.squash(exit.cause);
  // Anything else is this check's own failure, not the environment's; the runtime reports it on first use.
  if (!(error instanceof Config.ConfigError || error instanceof InvalidConfiguration)) return undefined;
  return `Invalid configuration. Fix these environment variables:\n${error.message}`;
};

/** Stops the process with the startup report when the environment is bad, before a route or job runs on it. */
export const exitOnBadConfig = () => {
  const failure = startupConfigFailure();
  if (failure === undefined) return;
  console.error(failure);
  process.exit(1);
};

export class AppConfig extends Context.Service<AppConfig>()("ployz/AppConfig", {
  make: makeAppConfig,
}) {
  static readonly layer = Layer.effect(this, this.make);
}
