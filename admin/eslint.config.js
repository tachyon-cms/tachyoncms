import js from "@eslint/js";
import svelte from "eslint-plugin-svelte";
import { defineConfig } from "eslint/config";
import globals from "globals";
import ts from "typescript-eslint";

const nodeOnly = ["process", "Buffer", "global", "require", "module", "__dirname", "__filename"];

export default defineConfig(
  { ignores: ["build/", ".svelte-kit/"] },
  js.configs.recommended,
  ts.configs.recommended,
  svelte.configs.recommended,
  {
    languageOptions: {
      globals: globals.browser,
      parserOptions: { extraFileExtensions: [".svelte"] },
    },
    // typescript-eslint turns no-undef off, so name the Node globals the browser lacks.
    rules: { "no-restricted-globals": ["error", ...nodeOnly] },
  },
  // Node runs only the config files and tests; the app itself runs in the browser.
  {
    files: ["*.{js,ts}", "**/*.test.ts"],
    languageOptions: { globals: globals.node },
    rules: { "no-restricted-globals": "off" },
  },
  {
    files: ["**/*.svelte", "**/*.svelte.ts"],
    languageOptions: { parserOptions: { projectService: true, parser: ts.parser } },
  },
);
