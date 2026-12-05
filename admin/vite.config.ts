import adapter from "@sveltejs/adapter-static";
import { sveltekit } from "@sveltejs/kit/vite";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [
    sveltekit({
      adapter: adapter({ fallback: "index.html" }),
      paths: { base: "/admin" },
    }),
  ],
  // The binary serves build/ as is, and a source map would ship the sources with it.
  build: { sourcemap: false },
  server: { proxy: { "/api": "http://localhost:3000" } },
});
