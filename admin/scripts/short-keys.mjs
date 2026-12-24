// Short text keys (vite.config.ts): a key like `account.keys.about.readDrafts` is spelled out
// in its text file and at every t() call, and gzips poorly. The build gives each key a short id
// instead (base 36 of its place in the sorted keys: one or two characters up to 1,296 keys, three
// past that); dev and Vitest keep the real keys, so a missing key still names itself there. t.ts
// is untouched: a plural keeps its `_one`/`_other` suffix, only the base changes.
//
// The ids exist only inside one build: the same key may get another id in the next. The id map
// and the guard against two files giving one key different text both assume one locale. When
// #291 translates the admin, run keyMap() once per locale over the same base list, or switch this
// plugin off: a locale file fetched at run time with full keys won't match any id.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const posix = (/** @type {string} */ p) => p.split("\\").join("/");
const SRC = posix(fileURLToPath(new URL("../src/", import.meta.url)));
const T = `${SRC}lib/i18n/t.ts`;
const PLURAL = /_(zero|one|two|few|many|other)$/;
// A call of the admin's t(): not `x.t(`, `$t(` or `post(`.
const CALL = /(?<![\w$.])t\(\s*/g;
const KEY = /^(["'])([\w.-]+)\1\s*[,)]/;

/** The text files: what t.ts and each module that calls addText() import as JSON. */
export function textFiles(src = SRC) {
  const out = new Set();
  for (const file of readdirSync(src, { recursive: true, encoding: "utf8" })) {
    if (!/\.(ts|svelte)$/.test(file) || /\.test\.ts$/.test(file)) continue;
    const path = posix(resolve(src, file));
    const code = readFileSync(path, "utf8");
    if (!/\baddText\(/.test(code)) continue;
    for (const [, spec] of code.matchAll(/(?:\bfrom\s*|\bimport\s*\(\s*)["']([^"']+\.json)["']/g))
      out.add(spec.startsWith("#lib/") ? `${src}lib/${spec.slice(5)}` : posix(resolve(dirname(path), spec)));
  }
  return [...out].sort();
}

/** Every key in `files`, and the short id for each. Two files that give one key different
 * text throw: only one of them would win at run time. */
export function keyMap(files = textFiles()) {
  /** @type {Map<string, [string, string]>} */
  const seen = new Map();
  for (const file of files)
    for (const [key, text] of Object.entries(JSON.parse(readFileSync(file, "utf8")))) {
      const before = seen.get(key);
      if (before && before[1] !== text)
        throw new Error(`Text key "${key}" is in ${before[0]} and ${file} with different text; keep one.`);
      seen.set(key, [file, text]);
    }
  const keys = [...seen.keys()];
  const bases = [...new Set(keys.map((k) => k.replace(PLURAL, "")))].sort();
  const ids = new Map(bases.map((k, i) => [k, i.toString(36)]));
  /** The short id of `key`, with its plural suffix; undefined when no text file has it. */
  const short = (/** @type {string} */ key) => {
    const plural = key.match(PLURAL)?.[0] ?? "";
    const id = ids.get(plural ? key.slice(0, -plural.length) : key);
    return id === undefined ? undefined : id + plural;
  };
  return { keys, short };
}

/** `code` with each t("key") made t("id"). Throws on a key that isn't a string literal or that
 * no text file has: the first would ship a raw key, the second an id nobody can read. */
export function rewrite(/** @type {string} */ code, /** @type {(k: string) => string | undefined} */ short) {
  let out = "";
  let at = 0;
  for (const m of code.matchAll(CALL)) {
    const start = m.index + m[0].length;
    if (code[start] === ")") continue; // `t()` in a comment
    const line = code.slice(0, m.index).split("\n").length;
    const lit = KEY.exec(code.slice(start));
    if (!lit) throw new Error(`line ${line}: t() takes a string literal key, so the build can shorten it: ${code.slice(m.index, start + 30).split("\n")[0]}`);
    const id = short(lit[2]);
    if (id === undefined) throw new Error(`line ${line}: no admin text for "${lit[2]}" in any text file.`);
    out += code.slice(at, start) + `"${id}"`;
    at = start + lit[1].length * 2 + lit[2].length;
  }
  return at ? out + code.slice(at) : code;
}

/** The Vite plugin: build only, before Svelte and the JSON loader see the sources. */
/** @param {string[]} [files] the text files; found from the code when left out */
export function shortKeys(files) {
  // Read at the build's start, not at config load: dev and Vitest never pay for it.
  /** @type {{ short: (k: string) => string | undefined, texts: Set<string> } | undefined} */
  let map;
  const load = () => {
    const list = files ?? textFiles();
    return (map ??= { short: keyMap(list).short, texts: new Set(list) });
  };
  return {
    name: "short-text-keys",
    apply: /** @type {const} */ ("build"),
    enforce: /** @type {const} */ ("pre"),
    buildStart() {
      load();
    },
    /** @param {string} code @param {string} id */
    transform(code, id) {
      const { short, texts } = load();
      const path = posix(id.split("?")[0]);
      if (texts.has(path) && !id.includes("?"))
        return JSON.stringify(Object.fromEntries(Object.entries(JSON.parse(code)).map(([k, v]) => [short(k), v])));
      if (id.includes("?") || !path.startsWith(SRC) || path === T || !/\.(svelte|ts)$/.test(path) || /\.test\.ts$/.test(path)) return;
      try {
        const out = rewrite(code, short);
        return out === code ? undefined : out;
      } catch (e) {
        throw new Error(`${path.slice(SRC.length - 4)}, ${/** @type {Error} */ (e).message}`, { cause: e });
      }
    },
  };
}
