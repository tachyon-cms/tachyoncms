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
  // The app's security rules (spec Constraints): no way to turn text into markup or code.
  {
    rules: {
      "svelte/no-at-html-tags": "error",
      "no-restricted-properties": [
        "error",
        { property: "innerHTML", message: "Build nodes, don't parse markup." },
        { property: "outerHTML", message: "Build nodes, don't parse markup." },
        { property: "insertAdjacentHTML", message: "Build nodes, don't parse markup." },
        { object: "document", property: "write", message: "document.write is forbidden." },
      ],
      "no-restricted-syntax": [
        "error",
        {
          selector: 'CallExpression[callee.name="t"][arguments.0.type!="Literal"]',
          message: "t() takes a string literal key, so the key scan finds every use.",
        },
        {
          selector: 'CallExpression[callee.property.name="createElement"][arguments.0.value="style"]',
          message: "No run-time <style>: the CSP forbids it.",
        },
      ],
      "no-eval": "error",
      "no-implied-eval": "error",
      "no-new-func": "error",
    },
  },
  // Node runs only the config files and tests; the app itself runs in the browser.
  {
    files: ["*.{js,ts}", "scripts/*.mjs", "**/*.test.ts"],
    languageOptions: { globals: globals.node },
    // Tests call t() with a missing key on purpose.
    rules: { "no-restricted-globals": "off", "no-restricted-syntax": "off" },
  },
  {
    files: ["**/*.svelte", "**/*.svelte.ts"],
    languageOptions: { parserOptions: { projectService: true, parser: ts.parser } },
  },
);
