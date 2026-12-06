import "@tanstack/react-start/server-only";
import * as OtelTracer from "@effect/opentelemetry/OtelTracer";
import * as Resource from "@effect/opentelemetry/Resource";
import type { ConfigStore } from "@ployz/sdk";
import { Layer, ManagedRuntime } from "effect";
import { OrganizationRuntimeLive } from "#/modules/machines/runtime-records.server";
import { PloyzLive } from "#/modules/runtime/ployz.server";
import { PolarLive } from "#/modules/billing/polar-provider.server";
import { PostHogLive } from "#/modules/analytics/posthog.server";
import { McpAnalyticsLive } from "#/modules/agent/agent-calls.server";
import { MailerLive } from "#/modules/mail/mailer.server";
import { SupportStaffLive } from "#/modules/organization/access.server";
import { GithubAuthorityLive } from "#/modules/github/github-authority.server";
import { GithubRepositoriesLive } from "#/modules/github/github-cli.server";
import { GithubApiLive } from "#/modules/github/github-observation.api";
import { GithubOidcKeysLive } from "#/modules/github/github-oidc.server";
import { GithubTokensLive } from "#/modules/github/github-token.server";
import { GithubSourcesLive } from "#/modules/github/github-sources.server";
import { InngestLive } from "#/modules/inngest/client";
import { AuthLive } from "#/modules/identity/auth.server";
import { AppConfig } from "#/server/config.server";
import { DatabaseLive } from "#/server/database.server";
import { SecretEncryptionLive } from "#/server/secret-encryption.server";
import { CloudStoreLive, cloudStoreLayer } from "#/modules/config-store/store-sdk.server";
import { RedactedLogsLive, redactSpanExits } from "#/server/log-redaction";

declare global {
  var ployzDevAppRuntime: ManagedRuntime.ManagedRuntime<AppServices, unknown> | undefined;
  var ployzDevConfigStores: Map<string, ConfigStore> | undefined;
}

const InfrastructureLive = Layer.mergeAll(
  SecretEncryptionLive,
  PolarLive,
  PostHogLive,
  McpAnalyticsLive,
  MailerLive,
  SupportStaffLive,
  InngestLive,
  GithubRepositoriesLive,
  GithubOidcKeysLive,
  import.meta.env.DEV ? cloudStoreLayer(globalThis.ployzDevConfigStores ??= new Map()) : CloudStoreLive,
  GithubSourcesLive,
).pipe(
  Layer.provideMerge(GithubApiLive),
  Layer.provideMerge(GithubTokensLive),
  Layer.provideMerge(GithubAuthorityLive),
  Layer.provideMerge(DatabaseLive),
  Layer.provideMerge(PloyzLive),
  Layer.provideMerge(AppConfig.layer),
);

const RuntimeLive = OrganizationRuntimeLive.pipe(
  Layer.provideMerge(InfrastructureLive),
);

// Effect spans go through the OpenTelemetry SDK the start command registers,
// so they nest under the HTTP server span and share its exporter. Without the
// SDK the global provider is a no-op and this costs nothing. The Resource only
// names the tracer; an unnamed instrumentation scope crashes the OTLP exporter.
// A span that ends on a failure records it, so its tracer names each failed query by its kind.
const TracingLive = redactSpanExits(OtelTracer.layerGlobal.pipe(
  Layer.provide(Resource.layer({ serviceName: "ployz-cloud" })),
));

// Every log, to the console and the span, names a failed query by its kind and never its params.
const AppLive = AuthLive.pipe(
  Layer.provideMerge(InfrastructureLive),
  Layer.merge(RuntimeLive),
  Layer.provideMerge(TracingLive),
  Layer.provideMerge(RedactedLogsLive),
);

export type AppServices = Layer.Success<typeof AppLive>;

export const AppRuntime = ManagedRuntime.make(AppLive);

// Vite's full reload re-evaluates every server module without running dispose hooks,
// so each edit would build a new runtime, and a new Postgres pool, beside the old one.
if (import.meta.env.DEV) {
  globalThis.ployzDevAppRuntime?.dispose().catch((cause: unknown) => {
    console.error("The previous runtime failed to shut down.", cause);
  });
  globalThis.ployzDevAppRuntime = AppRuntime;
}
