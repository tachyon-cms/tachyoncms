import { Linter } from "eslint";
import { expect, test } from "vitest";
import config from "../../eslint.config.js";

const linter = new Linter({ configType: "flat" });
// The snippet isn't a file on disk, so the type-aware project service can't find it.
const noProject = { files: ["**/*.svelte"], languageOptions: { parserOptions: { projectService: false } } };

function rules(code: string, filename = "src/lib/x.ts"): string[] {
  return linter.verify(code, [...config, noProject], { filename }).map((m) => m.ruleId ?? m.message);
}

test("{@html} is an error", () =>
  expect(rules("<div>{@html x}</div>", "src/lib/x.svelte")).toContain("svelte/no-at-html-tags"));

test("el.innerHTML = x is an error", () =>
  expect(rules("el.innerHTML = x;")).toContain("no-restricted-properties"));

test("outerHTML and insertAdjacentHTML are errors", () => {
  expect(rules("el.outerHTML = x;")).toContain("no-restricted-properties");
  expect(rules('el.insertAdjacentHTML("beforeend", x);')).toContain("no-restricted-properties");
});

test("document.write is an error", () =>
  expect(rules("document.write(x);")).toContain("no-restricted-properties"));

test("eval and new Function are errors", () => {
  expect(rules("eval(x);")).toContain("no-eval");
  expect(rules("new Function(x);")).toContain("no-new-func");
  expect(rules("setTimeout('x()', 1);")).toContain("no-implied-eval");
});

test("a run-time <style> is an error", () =>
  expect(rules('document.createElement("style");')).toContain("no-restricted-syntax"));

test("t(key) with a variable is an error", () =>
  expect(rules("t(key);")).toContain("no-restricted-syntax"));

test("t() with a literal key passes", () => expect(rules('t("test.hello");')).toEqual([]));

test("a run-time <script> or <iframe> is an error", () => {
  expect(rules('document.createElement("script");')).toContain("no-restricted-syntax");
  expect(rules('document.createElement("iframe");')).toContain("no-restricted-syntax");
});

test("srcdoc is an error", () => {
  expect(rules('f.setAttribute("srcdoc", x);')).toContain("no-restricted-syntax");
  expect(rules("f.srcdoc = x;")).toContain("no-restricted-properties");
});

test("<iframe>, <object> and <embed> elements are errors", () => {
  for (const tag of ["iframe", "object", "embed"])
    expect(rules(`<${tag} />`, "src/lib/x.svelte")).toContain("svelte/no-restricted-html-elements");
});

test("tests keep the run-time <style> rule", () =>
  expect(rules('document.createElement("style");', "src/lib/x.test.ts")).toContain("no-restricted-syntax"));

test("a link not built with resolve() is an error", () =>
  expect(rules('<a href="/admin/x/">x</a>', "src/lib/x.svelte")).toContain("svelte/no-navigation-without-resolve"));

test("session.schemas under lib/fields, lib/form, lib/richtext and lib/builder is an error", () => {
  for (const dir of ["fields", "form", "richtext", "builder"]) {
    expect(rules("session.schemas.find(x);", `src/lib/${dir}/x.ts`)).toContain("no-restricted-syntax");
    expect(rules("<script>session.schemas;</script>", `src/lib/${dir}/X.svelte`)).toContain("no-restricted-syntax");
  }
  // The list and the route pages keep reading the session.
  expect(rules("session.schemas.find(x);", "src/lib/list/x.ts")).toEqual([]);
});

test("destructuring schemas from session is an error there too", () => {
  expect(rules("const { schemas } = session;", "src/lib/form/x.ts")).toContain("no-restricted-syntax");
  expect(rules("let s; ({ schemas: s } = session);", "src/lib/form/x.ts")).toContain("no-restricted-syntax");
});

test("session[\"schemas\"] and an alias of session are errors there too", () => {
  expect(rules('session["schemas"].find(x);', "src/lib/fields/x.ts")).toContain("no-restricted-syntax");
  expect(rules("const s = session; s.schemas;", "src/lib/richtext/x.ts")).toContain("no-restricted-syntax");
});

test("a test under lib/fields may read session.schemas, but t(key) is still an error there", () => {
  expect(rules("session.schemas = [];", "src/lib/fields/x.test.ts")).toEqual([]);
  expect(rules("t(key);", "src/lib/fields/x.test.ts")).toContain("no-restricted-syntax");
});

test("t(key) with a variable is still an error there", () => {
  for (const dir of ["fields", "form", "richtext", "builder"]) {
    expect(rules("t(key);", `src/lib/${dir}/x.ts`)).toContain("no-restricted-syntax");
    expect(rules('document.createElement("style");', `src/lib/${dir}/x.ts`)).toContain("no-restricted-syntax");
  }
});
