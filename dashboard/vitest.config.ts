import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";
import { DurationSequencer } from "./src/test/duration-sequencer";

const sharedTestConfig = {
  testTimeout: 20_000,
  setupFiles: ["./src/test/setup-env.ts", "./vitest.setup.ts"],
  server: {
    deps: {
      inline: ["react", "react-dom"],
    },
  },
};

export default defineConfig({
  resolve: {
    alias: {
      "#": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  test: {
    sequence: { sequencer: DurationSequencer },
    maxConcurrency: 10,
    projects: [
      {
        test: {
          ...sharedTestConfig,
          name: "unit",
          include: ["src/**/*.test.{ts,tsx}", "tools/**/*.test.ts"],
          exclude: ["**/*.postgres.test.ts", "**/*.static.test.ts"],
          maxWorkers: 4,
          isolate: false,
        },
      },
      {
        resolve: {
          alias: {
            // The build-time entries TanStack Start's Vite plugin provides, so a test can dispatch a request the way the
            // app's server does.
            "#tanstack-router-entry": fileURLToPath(new URL("./src/router.tsx", import.meta.url)),
            "#tanstack-start-entry": fileURLToPath(new URL("./src/start.ts", import.meta.url)),
          },
        },
        test: {
          ...sharedTestConfig,
          // Inlined so start-server-core's imports of those entries resolve through the aliases above.
          server: { deps: { inline: [...sharedTestConfig.server.deps.inline, /@tanstack\/(react-start|react-start-server|start-server-core)\//] } },
          name: "postgres",
          include: ["src/**/*.postgres.test.ts"],
          // One server for the run; each file gets its own copy of the migrated database.
          globalSetup: ["./src/test/postgres.global-setup.ts"],
          maxWorkers: 4,
        },
      },
      {
        test: {
          ...sharedTestConfig,
          name: "static-analysis",
          include: ["src/**/*.static.test.ts"],
          maxWorkers: 1,
          testTimeout: 120_000,
        },
      },
    ],
  },
});
