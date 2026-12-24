import { execSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import adapter from "@sveltejs/adapter-static";
import { sveltekit } from "@sveltejs/kit/vite";
import { svelteTesting } from "@testing-library/svelte/vite";
import { configDefaults, defineConfig } from "vitest/config";
import { shortKeys } from "./scripts/short-keys.mjs";

// A fixed version name keeps two builds of one commit byte-identical; the default is the build time.
function versionName(): string {
  if (process.env.SOURCE_DATE_EPOCH) return process.env.SOURCE_DATE_EPOCH;
  try {
    return execSync("git rev-parse --short HEAD", { encoding: "utf8" }).trim();
  } catch {
    return "unversioned";
  }
}

const PAYLOAD = /@sveltejs[\\/]kit[\\/]src[\\/]runtime[\\/]client[\\/]payload\.js$/;
// A group takes whole module trees: over-capture loads code at startup, and the sign-in budget
// (scripts/size.mjs) is the backstop.
const SHELL =
  /node_modules[\\/](svelte[\\/]src[\\/](?!reactivity[\\/]|transition[\\/]|motion[\\/]|animate[\\/]|easing[\\/])|@sveltejs[\\/]kit[\\/]src[\\/](?!runtime[\\/]client[\\/]entry\.js|exports[\\/])|devalue[\\/]|clsx[\\/])/;
const SHELL_LIB =
  /^(?!.*node_modules).*[\\/]src[\\/]lib[\\/](ui[\\/](Dialog|Password|Banner|ErrorScreen|icons[\\/]Icon)\.svelte|next\.ts|api[\\/](errors|watch|where|client)\.ts|form[\\/]canonical\.ts|session\.svelte\.ts|i18n[\\/](en\.json|t\.ts)|schema[\\/]labels\.ts|nav\.ts)$/;

export default defineConfig({
  plugins: [
    // `vite build` only: every text key becomes a short id (scripts/short-keys.mjs), about 7 KB.
    shortKeys(),
    sveltekit({
      adapter: adapter({ fallback: "index.html" }),
      paths: { base: "/admin" },
      version: { name: versionName() },
      // Svelte's default scoped class, `svelte-<hash>`, with a one-letter prefix: it repeats in
      // every scoped rule and element, and no code reads it.
      compilerOptions: {
        cssHash: ({ hash, css, filename }) => `s${hash(filename === "(unknown)" ? css : (filename ?? css))}`,
        // Nothing reads `window.__svelte.v`.
        discloseVersion: false,
      },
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
    rolldownOptions: {
      treeshake: { manualPureFunctions: ["Extension.create", "Node.create", "Mark.create"] },
      // Sign-in loads these modules before any page; left alone they spread over about 14 tiny
      // files, each gzipped and fetched on its own. One chunk saves about 6 KB. A module sign-in
      // starts to import and this list misses stays in its own chunk: a budget cost, not a bug.
      // Not `strictExecutionOrder`: it costs 16 KB, and every module here already ran at startup.
      // A group also takes what its modules import, which would pull in Kit's payload.js; then
      // start.js would load the whole shell before `init` sets the payload, `$app/env` would read
      // no version, and the first failed chunk would reload the page instead of offering to. The
      // first group keeps payload.js where it was, and the preload helper stays out for the same
      // reason: start.js imports it.
      output: { codeSplitting: { groups: [{ name: "payload", test: PAYLOAD }, { name: "shell", test: (id) => SHELL.test(id) || SHELL_LIB.test(id) }] } },
    },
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
