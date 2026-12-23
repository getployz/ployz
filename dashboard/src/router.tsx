import type { ComponentType } from "react";
import type { DashboardSection } from "#/components/shell/dashboard-navigation-model";
import { initializeAuthSession } from "#/auth/auth-client";
import type { AuthSession } from "#/auth/auth";
import { followPostHogNavigation, getPostHogBrowserConfig, startPostHog, type PostHogBrowserConfig } from "#/modules/analytics/posthog";
import {
  createRouter as createTanStackRouter,
  useHydrated,
  useRouterState,
} from "@tanstack/react-router";
import { getGlobalStartContext } from "@tanstack/react-start";
import { routeTree } from "#/routeTree.gen";
import { setupRouterSsrQueryIntegration } from "@tanstack/react-router-ssr-query";
import { routerWithDbClient } from "@tanstack/react-router-with-db";
import { getDbClient } from "#/collections/scope";
import { endCollectionsOnSsrCleanup } from "#/collections/ssr-cleanup";
import { environmentManager, QueryClient } from "@tanstack/react-query";
import { ErrorPage } from "#/components/error-page";
import { NotFoundPage } from "#/components/not-found-page";
import { PloyzMark } from "#/components/icons/ployz-logo";
import { RouteContentSkeleton } from "#/components/route-content-skeleton";

function AppPending() {
  const hydrated = useHydrated();
  const hasResolvedLocation = useRouterState({
    select: (state) => state.resolvedLocation !== undefined,
  });

  if (hydrated && hasResolvedLocation) {
    return (
      <main className="mx-auto flex w-full max-w-6xl flex-col px-4 py-6 md:px-6 md:py-8">
        <RouteContentSkeleton />
      </main>
    );
  }

  return (
    <div
      role="status"
      aria-label="Opening Ployz"
      className="flex min-h-svh w-full flex-col items-center justify-center gap-3 bg-background"
    >
      <div className="app-boot-mark">
        <PloyzMark decorative />
      </div>
      <span className="app-boot-label text-sm text-muted-foreground">
        Opening Ployz…
      </span>
    </div>
  );
}

/** The router Start renders a request with, under the nonce its Content-Security-Policy names. */
export const getRouter = () => createAppRouter(getGlobalStartContext()?.cspNonce);

export function createAppRouter(cspNonce?: string) {
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: {
        // Keep SSR query reuse within a request, and avoid immediate browser refetches across rapid navigations.
        staleTime: environmentManager.isServer() ? 1000 * 5 : 30_000,
      },
    },
  });
  const dbClient = getDbClient(queryClient);
  const router = createTanStackRouter({
    routeTree,
    ssr: { nonce: cspNonce },
    context: { queryClient, dbClient },
    defaultNotFoundComponent: ({ data }) => <NotFoundPage data={data} />,
    defaultErrorComponent: ErrorPage,
    defaultPendingComponent: AppPending,
    scrollRestoration: true,
    scrollToTopSelectors: [
      '[data-scroll-restoration-id="wireframe-content"]',
    ],
    dehydrate: async () => {
      // The root loader owns auth; Start serializes this shared reference once.
      const root = router.state.matches.find((match) => match.routeId === "__root__");
      // SAFETY: __root__ loader returns this session shape; router matches erase loader-specific types.
      const data = root?.loaderData as { session: AuthSession | null } | undefined;
      return { authSession: data?.session ?? null, posthog: await getPostHogBrowserConfig() };
    },
    hydrate: (data: { authSession: AuthSession | null; posthog: PostHogBrowserConfig }) => {
      initializeAuthSession(data.authSession);
      startPostHog(data.posthog, data.authSession, router);
    },
    defaultPreload: "intent",
    defaultPreloadStaleTime: 30_000,
    defaultPendingMs: 150,
    defaultPendingMinMs: 0,
    // A page opened for another Environment, Service or Server starts fresh, so no draft, spinner or open dialog carries over.
    defaultRemountDeps: ({ params }) => params,
  });

  endCollectionsOnSsrCleanup(router, queryClient);
  setupRouterSsrQueryIntegration({ router, queryClient });
  router.subscribe("onBeforeNavigate", ({ toLocation }) => followPostHogNavigation(toLocation.pathname));

  return routerWithDbClient(router, dbClient);
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof getRouter>;
  }
  interface StaticDataRouteOption {
    /** An organization page's crumb, shown after its section's name in the top bar: Servers / hel-1 ⌄. Environment pages are named by EnvironmentCrumbs instead. */
    crumb?: ComponentType;
    /** The page's URL is itself a secret, so analytics never sees it (see modules/analytics/posthog.ts). */
    secret?: boolean;
    /** The rail place the page belongs to. A page without one is a panel over the canvas, so it is Architecture. */
    section?: DashboardSection;
    /** The page stands alone, without the rail, top bar or agent: first-run setup. */
    bare?: boolean;
  }
}
