import { execSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import adapter from "@sveltejs/adapter-static";
import { sveltekit } from "@sveltejs/kit/vite";
import { svelteTesting } from "@testing-library/svelte/vite";
import { configDefaults, defineConfig } from "vitest/config";

// A fixed version name keeps two builds of one commit byte-identical; the default is the build time.
function versionName(): string {
  if (process.env.SOURCE_DATE_EPOCH) return process.env.SOURCE_DATE_EPOCH;
  try {
    return execSync("git rev-parse --short HEAD", { encoding: "utf8" }).trim();
  } catch {
    return "unversioned";
  }
}

export default defineConfig({
  plugins: [
    sveltekit({
      adapter: adapter({ fallback: "index.html" }),
      paths: { base: "/admin" },
      version: { name: versionName() },
    }),
    // Only under Vitest: Svelte's browser build and DOM cleanup for component tests.
    svelteTesting(),
  ],
  build: {
    // The binary serves build/ as is, and a source map would ship the sources with it.
    sourcemap: false,
    // The CSP allows fonts and styles only from 'self', so no asset may become a data: URI.
    assetsInlineLimit: 0,
    // What the client bundle contains, for scripts/notices.mjs. It stays out of build/.
    license: { fileName: ".vite/license.json" },
    // TipTap's packages create every extension at module level, and the bundler can't tell
    // `Extension.create()` has no side effects, so unused ones (CharacterCount, Placeholder,
    // Focus, Selection, ListKit) shipped anyway. Marked pure, they drop when nothing uses them.
    rolldownOptions: { treeshake: { manualPureFunctions: ["Extension.create", "Node.create", "Mark.create"] } },
  },
  // TipTap's link extension finds addresses with linkifyjs; ours only links `http(s)://` ones, which
  // this much smaller finder covers.
  resolve: { alias: { linkifyjs: fileURLToPath(new URL("src/lib/richtext/linkify.ts", import.meta.url)) } },
  server: { proxy: { "/api": "http://localhost:3000" } },
  // e2e/ is Playwright's, against a real server.
  test: {
    exclude: [...configDefaults.exclude, "e2e/**"],
    // Bundled, not loaded by Node, so the linkifyjs alias above reaches it as it does in the build.
    server: { deps: { inline: ["@tiptap/extension-link"] } },
    // Styles stay out of the DOM in tests, except where a test reads what they compute: the
    // style module Svelte makes of `Row.svelte`, whose id ends in this query.
    css: { include: [/\/lib\/fields\/Row\.svelte\?svelte&type=style&lang\.css$/] },
  },
});
