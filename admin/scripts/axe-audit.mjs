// Every screen and every open dialog the e2e suite reaches must be checked with axe somewhere
// (spec: Accessibility). This reads the specs, not the browser: in each test it finds where a
// screen opens (`goto` or `toHaveURL`) and where a named dialog is first used, and counts one
// as checked when an `expectAccessible` call follows before the next screen opens. It lists
// each kind of screen and each dialog that is opened somewhere but never checked.
//
// What it can't see, so a spec has to say it plainly:
// - A URL it can't read: a `goto(x)` whose `x` isn't a literal, a `const` in the file, or
//   `.href`. Such a screen isn't counted at all.
// - A screen reached by a click with no `toHaveURL` after it: it's still the last screen.
// - Which collection a list or edit screen is for: only route kinds, plus the media library
//   and file screens when the slug is literal (library, photos, media) or comes from `pics(`.
// - A dialog found only by `getByRole("dialog")` with no name, or by a locator other than
//   `getByRole`.
// - A dialog that has closed before the `expectAccessible` call after it.
// - Helpers imported from another file (fixtures.ts, media.ts): their screens and dialogs
//   don't count.
// - Code it can't split into tests and helpers: it trusts the formatting, where a block ends
//   at the next line indented no deeper.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

/** The text of the call's first argument, from just after `(` to its matching `)` or `,`. */
function argAt(src, open) {
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    const c = src[i];
    if ("([{".includes(c)) depth++;
    else if (")]}".includes(c)) {
      if (depth === 0) return src.slice(open, i).trim();
      depth--;
    } else if (c === "," && depth === 0) return src.slice(open, i).trim();
  }
  return "";
}

const UPLOAD_SLUGS = /\/collections\/(library|photos|media)\//;

/** Which kind of screen a URL (or the expression for one) names, or undefined. */
/** `s` matched literally inside a RegExp. */
const literal = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

export function screenOf(expr, file) {
  let text = expr;
  // `list`, `doc.href`: what the file says they are.
  const name = /^[A-Za-z_$][\w$]*$/.exec(expr)?.[0];
  if (name) text = new RegExp(`\\b(?:const|let)\\s+${literal(name)}\\s*=\\s*([^;\\n]+)`).exec(file)?.[1] ?? expr;
  // A regular expression's `\/` is a slash too.
  text = text.replace(/\\\//g, "/");
  if (/\.href$/.test(text)) return "edit screen";
  if (/sign-in/.test(text)) return "sign-in";
  if (/\/setup\//.test(text)) return "setup";
  // Before the global and edit screen patterns: a document's History and a global's are one
  // screen (D1).
  if (/\/history\//.test(text)) return "history";
  if (/\/globals\//.test(text)) return "global";
  if (/\/account\/security\//.test(text)) return "account security";
  if (/\/account\/keys\//.test(text)) return "account keys";
  if (/\/account\/(?:`|"|'|\$\/$|$)/.test(text)) return "account profile";
  // Its own kind: without the users ability it's D2's permission text, as on the users list.
  if (/\/settings\/roles\//.test(text)) return "roles";
  // Every view (`?state=…`) is the one screen.
  if (/\/tools\/jobs\//.test(text)) return "tools jobs";
  // Before the collections patterns: `edit/new/` is a content type called `new`, not create.
  if (/\/content-types\/edit\//.test(text)) return "builder";
  if (/\/content-types\/new\//.test(text)) return "content type create";
  if (/\/content-types\//.test(text)) return "content types";
  const upload = UPLOAD_SLUGS.test(text) || (/\$\{slug\}/.test(text) && /\bslug\s*=\s*await\s+pics\(/.test(file));
  // Its own kind: without the users ability it's D2's permission text, not a list. `$/` ends
  // a regular expression's text.
  if (/\/collections\/users\/(?:\?|`|"|'|\$\/$|$)/.test(text)) return "users list";
  // D22 lists edit user and add user apart from other documents: the Account box is theirs.
  if (/\/collections\/users\/new\//.test(text)) return "user create";
  if (/\/collections\/users\/[^/?`"']+\//.test(text)) return "user edit";
  // Before the edit screen's pattern, which `trash/` would match as a document id (D1).
  if (/\/collections\/[^/`"']+\/trash\//.test(text)) return "trashed document";
  if (/\/collections\/[^/`"']+\/new\//.test(text)) return upload ? "file create screen" : "create screen";
  if (/\/collections\/[^/`"']+\/(?!new\/)[^/?`"']+\//.test(text)) return upload ? "file edit screen" : "edit screen";
  // The Trash is the list with `status=trash`, a screen of its own (D8).
  if (/\/collections\/[^/`"']+\/\?(?:[^`"']*&)?status=trash\b/.test(text)) return "trash list";
  if (/\/collections\/[^/`"']+\/(?:\?|`|"|'|$)/.test(text)) return upload ? "media library" : "list";
  if (/\/admin\/(?:\$|`|"|'|$)/.test(text)) return "dashboard";
  return undefined;
}

const DIALOG = /getByRole\(\s*"(?:alert)?dialog"\s*,\s*\{\s*name:\s*("(?:[^"\\]|\\.)*"|\/(?:[^/\\]|\\.)+\/[a-z]*)/g;

/** Where `src` opens a screen or a named dialog, or runs axe, in order. `helpers` maps a
 * function's name to what it opens, so a call to it counts as that. */
function eventsOf(src, file, helpers = new Map()) {
  const events = [];
  for (const m of src.matchAll(/\b(goto|toHaveURL)\(/g)) {
    const screen = screenOf(argAt(src, m.index + m[0].length), file);
    if (screen) events.push({ at: m.index, screen });
  }
  for (const m of src.matchAll(DIALOG)) events.push({ at: m.index, dialog: `dialog ${m[1]}` });
  for (const m of src.matchAll(/\bexpectAccessible\(/g)) events.push({ at: m.index, axe: true });
  for (const [name, opens] of helpers)
    for (const m of src.matchAll(new RegExp(`(?<![\\w$.])${literal(name)}\\(`, "g")))
      events.push(...opens.map((e) => ({ ...e, at: m.index })));
  return events.sort((a, b) => a.at - b.at);
}

/** Where the statement starting at `start` ends: the next line indented no deeper that
 * doesn't close it (the specs are formatted, so indentation follows the blocks). */
function blockEnd(src, start) {
  const lineStart = src.lastIndexOf("\n", start) + 1;
  const indent = /^ */.exec(src.slice(lineStart))[0].length;
  const next = new RegExp(`\\n {0,${indent}}(?![\\s})\\]])`, "g");
  next.lastIndex = start;
  return next.exec(src)?.index ?? src.length;
}

/** What a spec file opens and checks: `{ opened: Set, checked: Set }` of names. */
export function auditSource(src) {
  // Functions outside the tests, such as `const dialog = (page) => ...` or `async function
  // open(page)`, at any depth: a call to one counts as what it opens.
  const helpers = new Map();
  const tests = [...src.matchAll(/^ *test\(/gm)].map((m) => [m.index, blockEnd(src, m.index)]);
  const inTest = (at) => tests.some(([s, e]) => at > s && at < e);
  for (const m of src.matchAll(/^ *(?:const|let|(?:async\s+)?function)\s+([A-Za-z_$][\w$]*)\s*(?:=\s*(?:async\s*)?\(|\()/gm)) {
    if (inTest(m.index)) continue;
    const opens = eventsOf(src.slice(m.index, blockEnd(src, m.index)), src, helpers).filter((e) => !e.axe);
    if (opens.length) helpers.set(m[1], opens);
  }
  const opened = new Set();
  const checked = new Set();
  tests.forEach(([start, end]) => {
    // What is open now: the last screen, and the dialogs used since it opened.
    let open = [];
    for (const e of eventsOf(src.slice(start, end), src, helpers)) {
      if (e.screen) {
        open = [e.screen];
        opened.add(e.screen);
      } else if (e.dialog) {
        if (!open.includes(e.dialog)) open.push(e.dialog);
        opened.add(e.dialog);
      } else for (const o of open) checked.add(o);
    }
  });
  return { opened, checked };
}

// Fewer than this and a pattern has stopped matching: the suite opens 10 kinds of screen and
// 10 dialog names.
const AT_LEAST = { screens: 8, dialogs: 6 };

/** Each screen kind and dialog opened in `dir`'s specs and never checked with axe, sorted.
 * Throws when it finds so few that its patterns must have broken. */
export function audit(dir) {
  const opened = new Set();
  const checked = new Set();
  for (const name of readdirSync(dir).filter((f) => f.endsWith(".spec.ts"))) {
    const r = auditSource(readFileSync(join(dir, name), "utf8"));
    r.opened.forEach((o) => opened.add(o));
    r.checked.forEach((c) => checked.add(c));
  }
  const dialogs = [...opened].filter((o) => o.startsWith("dialog ")).length;
  const screens = opened.size - dialogs;
  if (screens < AT_LEAST.screens || dialogs < AT_LEAST.dialogs)
    throw new Error(
      `The axe audit found only ${screens} kind${screens === 1 ? "" : "s"} of screen and ${dialogs} dialog${dialogs === 1 ? "" : "s"} (at least ${AT_LEAST.screens} and ${AT_LEAST.dialogs} expected), so its patterns no longer match the specs.`,
    );
  return [...opened].filter((o) => !checked.has(o)).sort();
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const gaps = audit(process.argv[2] ?? "e2e");
  for (const g of gaps) console.log(g);
  console.log(`Screens and dialogs opened without an axe check: ${gaps.length ? gaps.length : "none"}`);
  if (gaps.length) process.exit(1);
}
