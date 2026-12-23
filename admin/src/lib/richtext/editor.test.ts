// @vitest-environment jsdom
import type { Editor, JSONContent } from "@tiptap/core";
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import { autosaver } from "#lib/edit/autosave.ts";
import { renderField } from "#lib/fields/test-utils.svelte.ts";
import { buildPatch } from "#lib/form/patch.ts";
import { type Field, session } from "#lib/session.svelte.ts";
import { createEditor, load, stripStyles } from "./editor.ts";
import field from "./field.json";
import { isAllowedUri, linkMark } from "./link.ts";
import { canonical, normalise } from "./normalise.ts";

type Fixture = { name: string; stored: JSONContent; canonical: JSONContent };
const fixtures = Object.values(import.meta.glob<Fixture>("./fixtures/*.json", { eager: true, import: "default" }));
const named = fixtures.map((f) => [f.name, f] as const);
const body = field as Field;

// jsdom lays nothing out; ProseMirror measures ranges when focus scrolls the caret into view.
Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList;
Range.prototype.getBoundingClientRect ??= () => new DOMRect();

const editors: Editor[] = [];
afterEach(() => {
  cleanup();
  editors.splice(0).forEach((e) => e.destroy());
  vi.useRealTimers();
});

async function open(value: unknown, features?: string[]) {
  const el = document.createElement("div");
  document.body.append(el);
  const changes: JSONContent[] = [];
  const errors: unknown[] = [];
  const editor = await createEditor(el, {
    value,
    features,
    onUserChange: (json) => changes.push(json),
    onContentError: (e) => errors.push(e),
  });
  editors.push(editor);
  return { editor, changes, errors, dom: editor.view.dom };
}

const tableLast: JSONContent = {
  type: "doc",
  content: [
    {
      type: "table",
      content: [{ type: "tableRow", content: [{ type: "tableCell", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] }] }],
    },
  ],
};

test.each(named)("%s opens with no content error and isn't dirty", async (_, f) => {
  const { editor, changes, errors } = await open(f.stored);
  expect(errors).toEqual([]);
  expect(editor.isEditable).toBe(true);
  expect(changes).toEqual([]);
  // What the editor holds reads back as the stored value, so a first edit changes only what's typed.
  expect(canonical(normalise(editor.getJSON(), [], body))).toEqual(f.canonical);
});

test("code with bold and with superscript opens editable, marks kept", async () => {
  const doc: JSONContent = {
    type: "doc",
    content: [
      {
        type: "paragraph",
        content: [
          { type: "text", text: "a", marks: [{ type: "bold" }, { type: "code" }] },
          { type: "text", text: "b", marks: [{ type: "code" }, { type: "superscript" }] },
        ],
      },
    ],
  };
  const { editor, errors } = await open(doc);
  expect(errors).toEqual([]);
  expect(canonical(normalise(editor.getJSON(), []))).toEqual(canonical(doc));
});

test("a trailing-node transaction before focus isn't dirty", async () => {
  const { editor, changes } = await open(tableLast);
  editor.view.dispatch(editor.state.tr.setMeta("poke", true));
  // The trailing node added its paragraph after the table, yet nobody typed.
  expect(editor.getJSON().content?.at(-1)?.type).toBe("paragraph");
  expect(changes).toEqual([]);
});

test("focus alone isn't a change, even when a plugin rewrites the document", async () => {
  const { editor, changes, dom } = await open(tableLast);
  await fireEvent.focus(dom);
  editor.view.dispatch(editor.state.tr.setMeta("poke", true));
  expect(editor.getJSON().content?.at(-1)?.type).toBe("paragraph");
  expect(changes).toEqual([]);
});

test("a change before any focus or input isn't the user's", async () => {
  const { editor, changes } = await open({ type: "doc", content: [{ type: "paragraph" }] });
  editor.commands.insertContent("x");
  expect(changes).toEqual([]);
});

test("first typed character makes it dirty", async () => {
  const { editor, changes, dom } = await open({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] });
  await fireEvent(dom, new Event("beforeinput", { bubbles: true }));
  editor.commands.insertContentAt(2, "b");
  expect(changes).toHaveLength(1);
  expect(canonical(normalise(changes[0], []))).toEqual({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "ab" }] }] });
});

test.each([
  "javascript:alert(1)",
  "JAVASCRIPT:alert(1)",
  "java\tscript:alert(1)",
  "java\nscript:alert(1)",
  " javascript:alert(1)",
  "\u0001javascript:alert(1)",
  "&#106;avascript:alert(1)",
  "javascript&colon;alert(1)",
  "data:text/html,<script>alert(1)</script>",
  "vbscript:msgbox(1)",
  "//evil.example",
  "/\\evil.example",
  " https://example.com",
  "https://exa mple.com",
  "ftp://example.com",
  "example.com",
  "",
  null,
])("%j href refused", (href) => {
  expect(isAllowedUri(href)).toBe(false);
});

test.each(["https://a.example/\u2028", "https://a.example/\u0085", "https://a.example/\u3000"])("%j href with a Unicode space refused", (href) => {
  expect(isAllowedUri(href)).toBe(false);
});

test("a byte-order mark isn't whitespace to the server, so the href passes as it does there", () => {
  expect(isAllowedUri("https://a.example/\ufeff")).toBe(true);
});

test.each(["http://example.com", "HTTPS://example.com/a?b#c", "mailto:a@example.com", "tel:+15555550100", "/about", "#top"])(
  "%s href allowed",
  (href) => {
    expect(isAllowedUri(href)).toBe(true);
  },
);

test("javascript: href refused by the editor", async () => {
  const { editor, dom } = await open({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] });
  await fireEvent.focus(dom);
  editor.commands.setTextSelection({ from: 1, to: 2 });
  expect(editor.commands.setLink({ href: "javascript:alert(1)" })).toBe(false);
  // Parsed as a paste would be: an `<a>` with a refused href isn't a link, so it's dropped.
  editor.commands.setContent('<p><a href="javascript:alert(1)">x</a> <a href="JaVaScRiPt:alert(1)">y</a></p>', { errorOnInvalidContent: false });
  expect(JSON.stringify(editor.getJSON())).not.toMatch(/javascript/i);
  expect(dom.querySelector("a")).toBeNull();
});

test("a link keeps only href, doc and newTab", async () => {
  const doc = { relationTo: "posts", value: "p1" };
  const value: JSONContent = {
    type: "doc",
    content: [{ type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "link", attrs: { doc, newTab: true } }] }] }],
  };
  const { editor } = await open(value);
  expect(editor.getJSON().content?.[0].content?.[0].marks).toEqual([{ type: "link", attrs: { href: null, doc, newTab: true } }]);
});

test("a code block language the server refuses is dropped before it's sent", async () => {
  const { editor, changes, dom } = await open({ type: "doc", content: [{ type: "paragraph" }] });
  await fireEvent.focus(dom);
  editor.commands.setContent({
    type: "doc",
    content: [
      { type: "codeBlock", attrs: { language: 'js" onload="x' }, content: [{ type: "text", text: "1" }] },
      { type: "codeBlock", attrs: { language: "c++" }, content: [{ type: "text", text: "2" }] },
    ],
  });
  const sent = normalise(changes.at(-1)!, []);
  expect(sent.content?.filter((n) => n.type === "codeBlock").map((n) => n.attrs?.language)).toEqual([undefined, "c++"]);
});

test("content error opens read-only", async () => {
  const bad = {
    type: "doc",
    content: [{ type: "paragraph", content: [{ type: "heading", attrs: { level: 2 }, content: [{ type: "text", text: "Inside" }] }] }],
  };
  const { editor, errors } = await open(bad);
  expect(errors).toHaveLength(1);
  editor.destroy();

  const r = renderField("richText", {}, bad);
  const region = await screen.findByRole("region", { name: "Thing" });
  expect(region.textContent).toContain("Inside");
  expect(screen.getByText("This text can't be edited here without losing part of it. Edit it through the API or ask an Admin.")).toBeTruthy();
  expect(screen.queryByRole("textbox")).toBeNull();
  // Never sent: the form still holds the stored value as it was.
  expect(r.emitted()).toEqual(bad);
});

test("disallowed feature shows the notice", async () => {
  const value: JSONContent = {
    type: "doc",
    content: [
      { type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", content: [{ type: "paragraph" }] }] }] },
      { type: "paragraph", content: [{ type: "text", text: "b", marks: [{ type: "bold" }] }] },
    ],
  };
  renderField("richText", { features: ["bold"] }, value);
  const box = await screen.findByRole("textbox", { name: "Thing" });
  const notice = await screen.findByText(
    "This text uses formatting this field no longer allows: Tables. Remove it before saving, or ask an Admin to turn it back on.",
  );
  expect(notice.closest("[role=status]")).toBeTruthy();
  expect(box.getAttribute("aria-describedby")?.split(" ")).toContain(notice.id);
});

test("the editor is a labelled multi-line textbox tied to its description and errors", async () => {
  renderField("richText", { admin: { description: "What it says" } }, null, { errors: ["is required"] });
  const box = await screen.findByRole("textbox", { name: "Thing" });
  expect(box.getAttribute("aria-multiline")).toBe("true");
  expect(box.getAttribute("aria-invalid")).toBe("true");
  const described = (box.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent);
  expect(described).toContain("What it says");
  expect(described.join(" ")).toContain("is required");
});

test("read-only fields can't be typed in", async () => {
  renderField("richText", {}, { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] }, { readOnly: true });
  const box = await screen.findByRole("textbox", { name: "Thing" });
  expect(box.getAttribute("contenteditable")).toBe("false");
  expect(box.getAttribute("aria-readonly")).toBe("true");
});

test("typing in the field sets the value to the editor's canonical output", async () => {
  const r = renderField("richText", {}, { type: "doc" });
  const box = await screen.findByRole("textbox", { name: "Thing" });
  await fireEvent.focus(box);
  const editor = (box as HTMLElement & { editor?: Editor }).editor!;
  editor.commands.insertContent("hi");
  expect(r.emitted()).toEqual({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "hi" }] }] });
});

test.each(named)("%s: three autosave intervals write nothing", async (_, f) => {
  const r = renderField("richText", body, structuredClone(f.stored));
  const before = JSON.stringify(r.emitted());
  const box = await screen.findByRole("textbox", { name: "Thing" });
  vi.useFakeTimers();
  const send = vi.fn(async () => {});
  const form = { get dirty() { return Object.keys(buildPatch([{ ...body, name: "f" }], { f: f.stored }, { f: r.emitted() }, session.schemas)).length > 0; } };
  const a = autosaver(form, 2000, send);
  // Opened, looked at and left: focus, a stray transaction, blur.
  await fireEvent.focus(box);
  const editor = (box as HTMLElement & { editor?: Editor }).editor!;
  editor.view.dispatch(editor.state.tr.setMeta("poke", true));
  await fireEvent.blur(box);
  a.poke();
  await vi.advanceTimersByTimeAsync(6000);
  await a.flush();
  expect(send).not.toHaveBeenCalled();
  expect(JSON.stringify(r.emitted())).toBe(before);
});

test("the editor adds no <style> element (CSP)", async () => {
  await open({ type: "doc" });
  expect(document.querySelector("style[data-tiptap-style]")).toBeNull();
});

test("a new value from outside loads without becoming the user's change", async () => {
  const r = renderField("richText", {}, { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "old" }] }] });
  const box = await screen.findByRole("textbox", { name: "Thing" });
  await fireEvent.focus(box);
  const next = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "new" }] }] };
  r.set(next);
  await vi.waitFor(() => expect(box.textContent).toBe("new"));
  expect(r.emitted()).toEqual(next);
});

const one = (marks: JSONContent["marks"]): JSONContent => ({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "ab", marks }] }] });

test.each([
  ["code", [{ type: "code" }]],
  ["a link", [{ type: "link", attrs: { href: "/x" } }]],
  ["a link to a document", [{ type: "link", attrs: { doc: { relationTo: "posts", value: "p1" } } }]],
])("ArrowRight at the end of %s changes nothing", async (_, marks) => {
  const { editor, changes, dom } = await open(one(marks));
  const before = JSON.stringify(editor.getJSON());
  await fireEvent.focus(dom);
  editor.commands.setTextSelection(3);
  await fireEvent.keyDown(dom, { key: "ArrowRight" });
  await fireEvent.keyDown(dom, { key: "End" });
  await fireEvent.keyDown(dom, { key: "ArrowRight" });
  expect(changes).toEqual([]);
  expect(JSON.stringify(editor.getJSON())).toBe(before);
});

test("a load from outside after focus isn't the user's change", async () => {
  const { editor, changes, dom } = await open(one([]));
  await fireEvent.focus(dom);
  load(editor, one([{ type: "bold" }]));
  expect(editor.getJSON().content?.[0].content?.[0].marks).toEqual([{ type: "bold" }]);
  expect(changes).toEqual([]);
});

test("a pasted address that isn't allowed never becomes a link", async () => {
  // jsdom has no ClipboardEvent; ProseMirror's pasteText only needs the constructor.
  globalThis.ClipboardEvent ??= class extends Event {} as unknown as typeof ClipboardEvent;
  const bad = "https://evil.com\\@good.com";
  expect(linkMark(true).options.shouldAutoLink(bad)).toBe(false);
  expect(linkMark(true).options.shouldAutoLink("https://good.com")).toBe(true);
  const { editor, dom } = await open(one([]));
  await fireEvent.focus(dom);
  editor.commands.setTextSelection({ from: 1, to: 3 });
  editor.view.pasteText(bad);
  expect(JSON.stringify(editor.getJSON())).not.toMatch(/"link"/);
});

const links = (editor: Editor) =>
  ((editor.getJSON() as JSONContent).content?.[0].content ?? []).flatMap((n) => (n.marks ?? []).filter((m) => m.type === "link").map((m) => [n.text, m.attrs?.href]));

test.each([
  ["see https://a.example/x?y=1 ", [["https://a.example/x?y=1", "https://a.example/x?y=1"]]],
  ["(https://a.example/x) ", [["https://a.example/x", "https://a.example/x"]]],
  ["https://en.example/A_(b) ", [["https://en.example/A_(b)", "https://en.example/A_(b)"]]],
  ["a.example ", []],
  ["me@a.example ", []],
  ["xhttps://a.example ", []],
  ["https://a.example. ", []],
  ["https://a.example", []],
  ["https://unpkg.com/pkg@1.0.0/dist/* ", [["https://unpkg.com/pkg@1.0.0/dist/*", "https://unpkg.com/pkg@1.0.0/dist/*"]]],
  ["https://a.example/x） ", []],
  ["https://a.example/100% ", []],
  ["1https://a.example ", []],
])("typing %j links only a whole web address", async (typed, want) => {
  const { editor, dom } = await open({ type: "doc", content: [{ type: "paragraph" }] });
  await fireEvent.focus(dom);
  editor.commands.insertContent(typed);
  expect(links(editor)).toEqual(want);
});

test("a web address pasted over a selection links it, and one pasted as text links itself", async () => {
  globalThis.ClipboardEvent ??= class extends Event {} as unknown as typeof ClipboardEvent;
  const { editor, dom } = await open(one([]));
  await fireEvent.focus(dom);
  editor.commands.setTextSelection({ from: 1, to: 3 });
  editor.view.pasteText("https://a.example/");
  expect(links(editor)).toEqual([["ab", "https://a.example/"]]);
  const empty = await open({ type: "doc", content: [{ type: "paragraph" }] });
  await fireEvent.focus(empty.dom);
  empty.editor.view.pasteText("see https://b.example/p, then");
  expect(links(empty.editor)).toEqual([["https://b.example/p", "https://b.example/p"]]);
});

// Where a pasted address starts and ends, as linkify finds it.
test.each([
  ["詳細はhttps://a.example/x", ["https://a.example/x"]],
  ["见https://a.example/x。", ["https://a.example/x。"]],
  ["éhttps://a.example", ["https://a.example"]],
  ["see_https://a.example/x", ["https://a.example/x"]],
  ["日1https://a.example", ["https://a.example"]],
  ["xhttps://a.example 1https://a.example", []],
  ['https://www.google.com/search?q="exact+phrase"&hl=en', ['https://www.google.com/search?q="exact+phrase"&hl=en']],
  ["https://a.example/users/<id>/posts", ["https://a.example/users/<id>/posts"]],
  ["https://unpkg.com/pkg@1.0.0/dist/*", ["https://unpkg.com/pkg@1.0.0/dist/*"]],
  ["（https://a.example/x）", ["https://a.example/x"]],
  ["「https://a.example/x」", ["https://a.example/x"]],
  ["https://a.example/100%", ["https://a.example/100"]],
  ["https://a.example/x(", ["https://a.example/x"]],
  ["https://😀.example/", ["https://😀.example/"]],
  ["https://a.example/a(b(c)d)", ["https://a.example/a(b(c)d"]],
  ["https://(a.example)", []],
])("pasting %j links %j", async (text, want) => {
  globalThis.ClipboardEvent ??= class extends Event {} as unknown as typeof ClipboardEvent;
  const { editor, dom } = await open({ type: "doc", content: [{ type: "paragraph" }] });
  await fireEvent.focus(dom);
  editor.view.pasteText(text);
  expect(links(editor).map(([, href]) => href)).toEqual(want);
});

test("a pasted address followed by 40,000 brackets links at once", async () => {
  globalThis.ClipboardEvent ??= class extends Event {} as unknown as typeof ClipboardEvent;
  const { editor, dom } = await open({ type: "doc", content: [{ type: "paragraph" }] });
  await fireEvent.focus(dom);
  // Trimming one bracket at a time and recounting took 26 s here; the test's timeout is 5 s.
  editor.view.pasteText("https://a" + ")]".repeat(20000));
  editor.view.pasteText(" https://b" + ")".repeat(40000));
  expect(links(editor).map(([, href]) => href)).toEqual(["https://a", "https://b"]);
});

test("a read-only field's links have no href to follow", async () => {
  const value = one([{ type: "link", attrs: { href: "/about" } }]);
  renderField("richText", {}, value, { readOnly: true });
  const box = await screen.findByRole("textbox", { name: "Thing" });
  const a = box.querySelector("a")!;
  expect(a.textContent).toBe("ab");
  expect(a.hasAttribute("href")).toBe(false);
});

test("an editable field's links keep their href", async () => {
  renderField("richText", {}, one([{ type: "link", attrs: { href: "/about" } }]));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  expect(box.querySelector("a")!.getAttribute("href")).toBe("/about");
});

test("stored links the server won't keep are named in the notice", async () => {
  renderField("richText", {}, one([{ type: "link", attrs: { href: "javascript:alert(1)" } }]));
  await screen.findByText("This text has links the server won't keep: javascript:alert(1). Remove them before saving.");
});

test("the notice region stays in the accessibility tree while empty", async () => {
  renderField("richText", {}, one([]));
  await screen.findByRole("textbox", { name: "Thing" });
  // The notice is the first live region; the one after it tells of pasted files.
  const status = screen.getAllByRole("status")[0];
  expect(status.textContent).toBe("");
  expect(status.classList.contains("vh")).toBe(true);
});

test("clicking the field's label focuses the editor", async () => {
  renderField("richText", {}, one([]));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  const label = screen.getByText("Thing", { selector: "label" });
  await fireEvent.click(label);
  await vi.waitFor(() => expect(document.activeElement).toBe(box));
});

const pasted = async (html: string, features?: string[]) => {
  globalThis.ClipboardEvent ??= class extends Event {} as unknown as typeof ClipboardEvent;
  const { editor, changes, dom } = await open({ type: "doc", content: [{ type: "paragraph" }] }, features);
  await fireEvent.focus(dom);
  editor.view.pasteHTML(html);
  return { editor, changes, sent: () => canonical(normalise(editor.getJSON(), [])) };
};

test("pasted HTML keeps what the schema has and drops styles, scripts and handlers", async () => {
  const { sent, editor } = await pasted(
    '<style>p{color:red}</style><script>alert(1)</script><p style="color:red" onclick="alert(1)"><b>a</b><span style="font-family:x">b</span><img src="https://x.example/i.png" onerror="alert(1)"><iframe src="https://x.example"></iframe></p>',
  );
  expect(sent()).toEqual({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a", marks: [{ type: "bold" }] }, { type: "text", text: "b" }] }] });
  expect(editor.view.dom.querySelectorAll("[style], [onclick], [onerror], script, iframe, img")).toHaveLength(0);
});

test("pasted formatting the field doesn't allow is dropped or turned into plain text", async () => {
  const { sent } = await pasted(
    '<h2>Head</h2><ul><li><p><b>one</b> <a href="https://x.example">two</a></p></li></ul><blockquote><p>q</p></blockquote><pre><code>c</code></pre><hr><table><tr><td>t</td></tr></table><p>a<br>b</p>',
    ["italic"],
  );
  expect(sent()).toEqual({
    type: "doc",
    content: [para("Head"), para("one two"), para("q"), para("c"), para("t"), para("a b")],
  });
});

test("pasted values the server refuses are made ones it takes", async () => {
  const { sent } = await pasted(
    '<pre><code class="language-c#">x</code></pre><table><tr><td colspan="5000">a</td></tr><tr><td>b</td><td>c</td><td>d</td></tr></table>',
  );
  const out = sent();
  expect(out.content?.[0]).toEqual({ type: "codeBlock", content: [{ type: "text", text: "x" }] });
  const rows = out.content?.[1].content ?? [];
  const width = (row: JSONContent) => (row.content ?? []).reduce((n, c) => n + Number(c.attrs?.colspan ?? 1), 0);
  expect(rows.map(width)).toEqual([3, 3]);
  expect(JSON.stringify(out)).not.toMatch(/5000/);
});

function para(text: string): JSONContent {
  return { type: "paragraph", content: [{ type: "text", text }] };
}

test("a link to a document has no href in the editor", async () => {
  renderField("richText", {}, one([{ type: "link", attrs: { doc: { relationTo: "posts", value: "p1" } } }]));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  expect(box.querySelector("a")!.hasAttribute("href")).toBe(false);
});

test.each([
  ['<h1 level="9">x</h1>', { type: "heading", attrs: { level: 1 }, content: [{ type: "text", text: "x" }] }],
  ['<h3 level="0">x</h3>', { type: "heading", attrs: { level: 3 }, content: [{ type: "text", text: "x" }] }],
  ['<ol start="-3"><li><p>x</p></li></ol>', { type: "orderedList", content: [{ type: "listItem", content: [para("x")] }] }],
  ['<ol start="5000000"><li><p>x</p></li></ol>', { type: "orderedList", content: [{ type: "listItem", content: [para("x")] }] }],
  ['<ol start="7"><li><p>x</p></li></ol>', { type: "orderedList", attrs: { start: 7 }, content: [{ type: "listItem", content: [para("x")] }] }],
])("pasted %s keeps only what the server takes", async (html, want) => {
  const { sent } = await pasted(html);
  expect(sent().content?.[0]).toEqual(want);
});

test.each([
  ['<p><a href="https://ok.example" doc="evil">x</a></p>', { href: "https://ok.example" }],
  ['<p><a href="https://ok.example" newtab="yes">x</a></p>', { href: "https://ok.example" }],
  ['<p><a href="https://ok.example" target="_blank">x</a></p>', { href: "https://ok.example", newTab: true }],
])("a pasted link %s takes no attribute from the markup but its address", async (html, attrs) => {
  const { sent } = await pasted(html);
  expect(sent().content?.[0].content?.[0].marks).toEqual([{ type: "link", attrs }]);
});

test.each(['colwidth="0"', 'colwidth="abc"', 'colwidth="100,200"', 'colspan="2" colwidth="100"'])(
  "a pasted cell with %s gets no colwidth the server refuses",
  async (cell) => {
    const { sent } = await pasted(`<table><tr><td ${cell}>a</td><td>b</td><td>c</td></tr></table>`);
    for (const c of sent().content?.[0].content?.[0].content ?? []) {
      const w = c.attrs?.colwidth as unknown;
      if (w !== undefined) expect(Array.isArray(w) && w.length === Number(c.attrs?.colspan ?? 1) && w.every((n) => Number.isInteger(n) && n >= 1)).toBe(true);
    }
  },
);

test.each([
  ["<!--<style>-->a<p>after</p>", ["a", "after"]],
  ["<p>before</p><style>unclosed f", ["before", "unclosed f"]],
  ["<p>x</p><script>alert(1)</script><p>y</p>", ["x", "y"]],
])("pasted %j keeps every bit of text outside style and script", async (html, texts) => {
  const { editor } = await pasted(html);
  const text = editor.getText();
  for (const t of texts) expect(text).toContain(t);
  expect(text).not.toContain("alert");
});

test("a final empty paragraph after a list isn't stored, and an edit undone is clean again", async () => {
  const stored: JSONContent = { type: "doc", content: [{ type: "bulletList", content: [{ type: "listItem", content: [para("a")] }] }] };
  const r = renderField("richText", body, structuredClone(stored));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  await fireEvent.focus(box);
  const editor = (box as HTMLElement & { editor?: Editor }).editor!;
  editor.commands.insertContentAt(3, "b");
  expect(r.emitted()).toEqual({ type: "doc", content: [{ type: "bulletList", content: [{ type: "listItem", content: [para("ba")] }] }] });
  editor.commands.undo();
  expect(buildPatch([{ ...body, name: "f" }], { f: stored }, { f: r.emitted() }, session.schemas)).toEqual({});
});

test("a stored doc ending in a list and an empty paragraph is clean again after an edit is undone", async () => {
  const stored: JSONContent = { type: "doc", content: [{ type: "bulletList", content: [{ type: "listItem", content: [para("a")] }] }, { type: "paragraph" }] };
  const r = renderField("richText", body, structuredClone(stored));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  await fireEvent.focus(box);
  const editor = (box as HTMLElement & { editor?: Editor }).editor!;
  editor.commands.insertContentAt(3, "b");
  expect(buildPatch([{ ...body, name: "f" }], { f: stored }, { f: r.emitted() }, session.schemas)).not.toEqual({});
  editor.commands.undo();
  expect(buildPatch([{ ...body, name: "f" }], { f: stored }, { f: r.emitted() }, session.schemas)).toEqual({});
});

test("a style tag split around another one doesn't survive the paste strip", () => {
  for (const html of ["<scr<script></script>ipt>alert(1)</script>a", "<sty<style>x</style>le>p{}</style><p>b</p>", "<li<link>nk href=x>"]) {
    expect(stripStyles(html)).not.toMatch(/<(style|script|link)\b/i);
  }
  expect(stripStyles("<p>plain</p>")).toBe("<p>plain</p>");
});
