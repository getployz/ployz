import {
  HeadContent,
  Outlet,
  ScriptOnce,
  Scripts,
  createRootRouteWithContext,
} from "@tanstack/react-router";
import { TanStackRouterDevtoolsPanel } from "@tanstack/react-router-devtools";
import { TanStackDevtools } from "@tanstack/react-devtools";
import { FormDevtoolsPanel } from "@tanstack/react-form-devtools";
import { ReactQueryDevtoolsPanel } from "@tanstack/react-query-devtools";
import { ThemeProvider } from "#/components/theme-provider";
import { Toaster } from "#/components/ui/sonner";
import { IdentityStep } from "#/modules/passkeys/identity-step-dialog";
import { getAuthSession } from "#/auth/auth";
import {
  getServerThemeClassName,
  getTheme,
} from "#/utils/theme";
import { getTimeZone, writeTimeZone } from "#/utils/time-zone";
import appCss from "#/styles.css?url";
import geistLatin from "@fontsource-variable/geist/files/geist-latin-wght-normal.woff2?url";
import type { QueryClient } from "@tanstack/react-query";
import type { DbClient } from "@tanstack/react-db";
import { useEffect } from "react";

/** Zod, inside Better Auth, probes for `new Function`, which our Content-Security-Policy refuses and reports on every page. */
const stopZodEvalProbe = "globalThis.__zod_globalConfig={jitless:true}";

export const Route = createRootRouteWithContext<{
  queryClient: QueryClient;
  dbClient: DbClient;
}>()({
  loader: async () => {
    const theme = getTheme();
    const session = await getAuthSession();

    return {
      theme,
      session,
      timeZone: getTimeZone(),
    };
  },
  head: () => ({
    meta: [
      {
        charSet: "utf-8",
      },
      {
        name: "viewport",
        content: "width=device-width, initial-scale=1",
      },
      {
        title: "Ployz",
      },
      {
        name: "application-name",
        content: "Ployz",
      },
    ],
    links: [
      {
        rel: "stylesheet",
        href: appCss,
      },
      // Fetched with the page, so text never paints in the fallback and then moves when Geist arrives.
      { rel: "preload", as: "font", type: "font/woff2", href: geistLatin, crossOrigin: "anonymous" },
      {
        rel: "icon",
        type: "image/svg+xml",
        href: "/assets/logo-mark.svg",
      },
    ],
  }),
  component: RootComponent,
  shellComponent: RootDocument,
});

function RootComponent() {
  const { theme } = Route.useLoaderData();
  useEffect(() => writeTimeZone(), []);
  useEffect(() => {
    void import("@ployz/sdk/warm").then(({ warmWasm }) => warmWasm()).catch(() => undefined);
  }, []);
  return (
    <ThemeProvider theme={theme}>
      <Outlet />
      <Toaster />
      <IdentityStep />
    </ThemeProvider>
  );
}

function RootDocument({
  children,
}: {
  children: React.ReactNode;
}) {
  const theme = Route.useLoaderData()?.theme ?? "system";
  return (
    <html
      lang="en"
      className={getServerThemeClassName(theme)}
      suppressHydrationWarning
    >
      <head>
        <ScriptOnce>{stopZodEvalProbe}</ScriptOnce>
        <HeadContent />
      </head>
      <body className="font-sans antialiased [overflow-wrap:anywhere]">
        {children}
        <TanStackDevtools
          eventBusConfig={{
            connectToServerBus: true,
          }}
          config={{
            hideUntilHover: true,
            position: "bottom-right",
          }}
          plugins={[
            {
              name: "Tanstack Router",
              render: <TanStackRouterDevtoolsPanel />,
            },
            {
              name: "TanStack Query",
              render: <ReactQueryDevtoolsPanel />,
            },
            {
              name: "TanStack Form",
              render: (_el, props) => <FormDevtoolsPanel {...props} />,
            },
          ]}
        />
        <Scripts />
      </body>
    </html>
  );
}
