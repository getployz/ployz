import { defineConfig, type Plugin } from "vite";
import { contentPolicy, headersFile, readSettings, type Settings } from "./build/settings.ts";

/** The policy also stands in the page, so a host that sends no headers still gets most of it. */
const policy = (settings: Settings): Plugin => ({
  name: "approvals-policy",
  transformIndexHtml: () => [{
    tag: "meta", injectTo: "head-prepend",
    attrs: { "http-equiv": "Content-Security-Policy", content: contentPolicy(settings) },
  }],
  generateBundle() {
    this.emitFile({ type: "asset", fileName: "_headers", source: headersFile(settings) });
  },
});

export default defineConfig(() => {
  const settings = readSettings(process.env);
  return {
    base: "./",
    define: { __SETTINGS__: JSON.stringify(settings) },
    plugins: [policy(settings)],
    build: { target: "es2024", assetsInlineLimit: 0, modulePreload: false },
  };
});
