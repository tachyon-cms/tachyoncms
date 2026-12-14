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

// The form draws from the schema list its context holds (D10), which the builder's editor view
// fills with a draft; a read of the session's would draw the stored schemas instead.
const sessionSchemas = [
  'MemberExpression[object.name="session"][property.name="schemas"]',
  'MemberExpression[object.name="session"][property.value="schemas"]',
  // Destructured, in a declaration or an assignment.
  ':matches(VariableDeclarator[init.name="session"], AssignmentExpression[right.name="session"]) > ObjectPattern > Property[key.name="schemas"]',
  // An alias would read it unseen.
  ':matches(VariableDeclarator[init.name="session"][id.type="Identifier"], AssignmentExpression[right.name="session"][left.type="Identifier"])',
].map((selector) => ({
  selector,
  message: "Read the schema list from the form's context (formContext().schemas), or take it as an argument.",
}));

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
  // Flat config replaces a rule's options, so the base selectors are repeated here.
  {
    files: ["src/lib/fields/**", "src/lib/form/**", "src/lib/richtext/**", "src/lib/builder/**"],
    // A test sets the session's schemas up, as the app's load does.
    ignores: ["**/*.test.ts"],
    rules: { "no-restricted-syntax": ["error", tLiteral, ...markup, ...sessionSchemas] },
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
  { rules: { "svelte/no-restricted-html-elements": ["error", "iframe", "object", "embed"] }, files: ["**/*.svelte"] },
  {
    files: ["**/*.svelte", "**/*.svelte.ts"],
    languageOptions: { parserOptions: { projectService: true, parser: ts.parser } },
  },
);
