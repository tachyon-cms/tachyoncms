import js from "@eslint/js";
import svelte from "eslint-plugin-svelte";
import { defineConfig } from "eslint/config";
import globals from "globals";
import ts from "typescript-eslint";

const tLiteral = {
  selector: 'CallExpression[callee.name="t"][arguments.0.type!="Literal"]',
  message: "t() takes a string literal key, so the key scan finds every use.",
};
const created = (/** @type {string} */ tag) => ({
  selector: `CallExpression[callee.property.name="createElement"][arguments.0.value="${tag}"]`,
  message: `No run-time <${tag}>: the CSP forbids it.`,
});
const markup = [
  created("style"),
  created("script"),
  created("iframe"),
  {
    selector: 'CallExpression[callee.property.name="setAttribute"][arguments.0.value=/^srcdoc$/i]',
    message: "srcdoc runs markup; the CSP forbids it.",
  },
];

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
        { property: "srcdoc", message: "srcdoc runs markup; the CSP forbids it." },
        { property: "innerHTML", message: "Build nodes, don't parse markup." },
        { property: "outerHTML", message: "Build nodes, don't parse markup." },
        { property: "insertAdjacentHTML", message: "Build nodes, don't parse markup." },
        { object: "document", property: "write", message: "document.write is forbidden." },
      ],
      "no-restricted-syntax": ["error", tLiteral, ...markup],
      "no-eval": "error",
      "no-implied-eval": "error",
      "no-new-func": "error",
    },
  },
  // Node runs only the config files and tests; the app itself runs in the browser.
  {
    files: ["*.{js,ts}", "scripts/*.mjs", "**/*.test.ts", "e2e/**/*.ts"],
    languageOptions: { globals: globals.node },
    rules: { "no-restricted-globals": "off" },
  },
  // The i18n tests call t() with a missing key on purpose.
  {
    files: ["src/lib/i18n/*.test.ts"],
    rules: { "no-restricted-syntax": ["error", ...markup] },
  },
  {
    rules: {
      "svelte/no-restricted-html-elements": ["error", "iframe", "object", "embed"],
      // The admin's links are built with the /admin/ base in them, for routes later steps add.
      "svelte/no-navigation-without-resolve": ["error", { ignoreLinks: true }],
    },
    files: ["**/*.svelte"],
  },
  {
    files: ["**/*.svelte", "**/*.svelte.ts"],
    languageOptions: { parserOptions: { projectService: true, parser: ts.parser } },
  },
);
