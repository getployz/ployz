import { defineConfig, type Plugin, searchForWorkspaceRoot } from 'vite'
import { devtools } from '@tanstack/devtools-vite'
import { nitro } from 'nitro/vite'

import { tanstackStart } from '@tanstack/react-start/plugin/vite'

import viteReact from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import { PLOYZ_SDK, PLOYZ_SDK_AND_SUBPATHS } from './vite.sdk'
import { SECURITY_HEADERS } from './src/server/security-headers'

const marketingOrigin = process.env['MARKETING_ORIGIN']

/**
 * Fails the build when a page would wait for the SDK's WASM before it hydrates: `wasm.browser.mjs` awaits the download at
 * its top level, so whatever imports it statically waits too, and never runs when the download fails. The router loads
 * the client entry and each open route's chunks before it hydrates, so those reach the SDK only through `import()`.
 */
function hydratesWithoutWasm(): Plugin {
  return {
    name: 'hydrates-without-wasm',
    applyToEnvironment: (environment) => environment.name === 'client',
    generateBundle(_, bundle) {
      const chunks = Object.values(bundle).filter((output) => output.type === 'chunk')
      const wasm = chunks.find((chunk) => chunk.moduleIds.some((id) => id.endsWith('/ployz-sdk/wasm.browser.mjs')))
      if (wasm === undefined) this.error('No chunk holds wasm.browser.mjs, so nothing checks that pages hydrate without it.')
      const importers = new Map([[wasm.fileName, [wasm.name]]])
      for (const [file, path] of importers) {
        for (const chunk of chunks) {
          if (chunk.imports.includes(file) && !importers.has(chunk.fileName)) importers.set(chunk.fileName, [chunk.name, ...path])
        }
      }
      const blocked = chunks.filter((chunk) => importers.has(chunk.fileName) && (chunk.isEntry || chunk.facadeModuleId?.includes('tsr-split=')))
      if (blocked.length === 0) return
      this.error(`These wait for the SDK's WASM before they hydrate. Import @ployz/sdk with import() on the way:\n${
        blocked.map((chunk) => `  ${chunk.facadeModuleId?.replace(`${process.cwd()}/`, '')}: ${importers.get(chunk.fileName)?.join(' > ')}`).join('\n')}`)
    },
  }
}

const config = defineConfig({
  resolve: {
    tsconfigPaths: true,
  },
  ssr: {
    external: [PLOYZ_SDK],
  },
  optimizeDeps: {
    exclude: [PLOYZ_SDK],
    // tanstackStart excludes better-auth, so the scanner never sees what its client imports; vite then finds these
    // on first page load, re-optimizes and reloads into stale `?v=` hashes (504 Outdated Optimize Dep).
    include: [
      '@better-auth/core',
      '@better-auth/core/api',
      '@better-auth/core/db',
      '@better-auth/core/db/adapter',
      '@better-auth/core/db/internal',
      '@better-auth/core/env',
      '@better-auth/core/error',
      '@better-auth/core/instrumentation',
      '@better-auth/core/oauth2',
      '@better-auth/core/social-providers',
      '@better-auth/core/utils/db',
      '@better-auth/core/utils/deprecate',
      '@better-auth/core/utils/email',
      '@better-auth/core/utils/error-codes',
      '@better-auth/core/utils/host',
      '@better-auth/core/utils/id',
      '@better-auth/core/utils/ip',
      '@better-auth/core/utils/is-api-error',
      '@better-auth/core/utils/json',
      '@better-auth/core/utils/string',
      '@better-auth/core/utils/url',
      'nanostores',
    ],
  },
  server: {
    strictPort: true,
    fs: { allow: [searchForWorkspaceRoot(process.cwd()), '../core/crates/ployz-sdk/generated/config_wasm_bg.wasm', '../core/crates/ployz-sdk/generated/connect_wasm_bg.wasm'] },
    // Dev only: Vite answers asset-looking paths (`.js`, `.css`, images) itself before any app route runs, so the
    // marketing proxy (src/routes/$.tsx) never sees the marketing site's built assets. Production has no such layer.
    proxy: marketingOrigin ? { '/_astro': marketingOrigin, '/pagefind': marketingOrigin } : undefined,
  },
  plugins: [
    devtools(),
    tailwindcss(),
    tanstackStart({ client: { entry: './client.tsx' } }),
    nitro({
      plugins: ['./src/server/config-check.nitro.ts', './src/server/unhandled-errors.nitro.ts'],
      rollupConfig: {
        external: [PLOYZ_SDK_AND_SUBPATHS],
        // Rolldown merges shared modules into the router's chunk through an import cycle, which can read a constant before
        // it is set and answer every page with a 500 (rolldown#11068).
        experimental: { chunkOptimization: { mergeCommonChunks: false } },
      },
      compressPublicAssets: { gzip: true, brotli: true },
      // Static files. Start answers everything else and sets these itself: a route rule skips error answers.
      routeRules: { '/**': { headers: { ...SECURITY_HEADERS } } },
    }),
    viteReact(),
    hydratesWithoutWasm(),
  ],
})

export default config
