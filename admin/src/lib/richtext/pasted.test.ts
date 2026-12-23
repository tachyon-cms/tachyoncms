// @vitest-environment jsdom
import type { Editor, JSONContent } from "@tiptap/core";
import { afterEach, expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { createEditor } from "./editor.ts";
import { readData } from "./link.ts";
import { gatePasted } from "./paste.ts";
import field from "./field.json";
import fixture from "./fixtures/embedded-nodes.json";
import { canonical, normalise } from "./normalise.ts";
import { type PasteContext, pastedAttrs } from "./pasted.ts";

const body = field as Field;
const A = "0199d5c4-0000-7000-8000-0000000000b1";
const M = "0199d5c4-0000-7000-8000-0000000000d1";
const B = "0199d5c4-0000-7000-8000-0000000000c1";
const ctx: PasteContext = { field: body, schemas: [], path: "body" };

// jsdom lays nothing out; ProseMirror measures ranges when focus scrolls the caret into view.
Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList;
Range.prototype.getBoundingClientRect ??= () => new DOMRect();
globalThis.ClipboardEvent ??= class extends Event {} as unknown as typeof ClipboardEvent;

const editors: Editor[] = [];
afterEach(() => editors.splice(0).forEach((e) => e.destroy()));

async function open(value: unknown, f: Field = body, features?: string[]) {
  const el = document.createElement("div");
  document.body.append(el);
  const editor = await createEditor(el, {
    value,
    features,
    onUserChange: () => {},
    onContentError: () => {},
    pasted: (type, a) => pastedAttrs(type, a, { ...ctx, field: f }),
  });
  editors.push(editor);
  return editor;
}

/** What a copy of everything in `editor` puts on the clipboard, read as markup. */
const copied = (editor: Editor) => new XMLSerializer().serializeToString(editor.view.serializeForClipboard(editor.state.doc.slice(0, editor.state.doc.content.size)).dom);

/** `html` pasted into a new empty editor for `f`, as the server would be sent it. */
async function pasteInto(html: string, f: Field = body, features?: string[]) {
  const editor = await open({ type: "doc", content: [{ type: "paragraph" }] }, f, features);
  editor.view.pasteHTML(html);
  return canonical(normalise(editor.getJSON(), [], f));
}

const embed = (type: string, attrs: unknown) => `<div class="rt-embed" data-type="${type}" data-attrs='${JSON.stringify(attrs)}'>x</div><p>after</p>`;
const after = { type: "paragraph", content: [{ type: "text", text: "after" }] };

test("each embed and a document link survive a copy and paste, a block without its id", async () => {
  const source = await open(fixture.stored);
  const want = structuredClone(fixture.canonical) as JSONContent;
  delete want.content![3].attrs!.id;
  expect(await pasteInto(copied(source))).toEqual(want);
});

test("a field with other targets keeps none of them, and the linked text unlinked", async () => {
  const source = await open(fixture.stored);
  const narrow = { name: "brief", type: "richText", relationTo: ["posts"] } as Field;
  expect(await pasteInto(copied(source), narrow)).toEqual({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "Ann" }] }] });
});

test.each([
  ["relationship", { relationTo: "users", value: A }],
  ["relationship", { relationTo: "authors", value: "1 OR 1=1" }],
  ["relationship", { relationTo: "authors" }],
  ["upload", { relationTo: "posts", value: M }],
  ["block", { blockType: "hero" }],
  ["block", { blockType: "cta", fields: "x" }],
  ["block", "not an object"],
])("a pasted %s holding %j is dropped whole", async (type, attrs) => {
  expect(pastedAttrs(type as "block", attrs, ctx)).toBeNull();
  expect(await pasteInto(embed(type, attrs))).toEqual({ type: "doc", content: [after] });
});

test("an embed whose data isn't JSON, or has none, is dropped whole", async () => {
  expect(await pasteInto(`<div class="rt-embed" data-type="block" data-attrs="{nope">x</div><div class="rt-embed" data-type="block">y</div><p>after</p>`)).toEqual({ type: "doc", content: [after] });
});

test("a block's fields keep only its own, never its id, and links inside as IDs", () => {
  const attrs = JSON.parse(`{"blockType":"cta","id":"${B}","fields":{"label":"Go","author":{"id":"${A}","name":"<b>Spoof</b>"},"admin":true,"__proto__":{"label":"Evil"}}}`);
  const out = pastedAttrs("block", attrs, ctx);
  expect(out).toEqual({ blockType: "cta", fields: { label: "Go", author: A } });
  expect(Object.getPrototypeOf(out!.fields)).toBe(Object.prototype);
  expect(pastedAttrs("relationship", { relationTo: "authors", value: { id: A, name: "x" } }, ctx)).toEqual({ relationTo: "authors", value: A });
});

test("a node's field the user may not write is left out", () => {
  const may = (p: string) => p !== "body.caption";
  expect(pastedAttrs("upload", { relationTo: "media", value: M, fields: { caption: "Hi", credit: A } }, { ...ctx, may })).toEqual({ relationTo: "media", value: M, fields: { credit: A } });
});

test("a block whose field the client would refuse is dropped", () => {
  const strict = { ...body, blocks: [{ slug: "cta", fields: [{ name: "label", type: "text", maxLength: 3 }] }] } as Field;
  expect(pastedAttrs("block", { blockType: "cta", fields: { label: "Far too long" } }, { ...ctx, field: strict })).toBeNull();
  expect(pastedAttrs("block", { blockType: "cta", fields: { label: "Go" } }, { ...ctx, field: strict })).toEqual({ blockType: "cta", fields: { label: "Go" } });
});

test("a block type the field's features turn off is dropped", async () => {
  expect(await pasteInto(embed("block", { blockType: "cta" }), body, ["bold"])).toEqual({ type: "doc", content: [after] });
});

test.each([
  ['<a href="javascript:alert(1)" data-doc=\'{"relationTo":"authors","value":"' + A + '"}\'>t</a>'],
  ['<a data-doc=\'{"relationTo":"users","value":"' + A + '"}\'>t</a>'],
  ['<a data-doc=\'{"relationTo":"authors","value":"javascript:alert(1)"}\'>t</a>'],
  ['<a data-doc="{nope">t</a>'],
])("a document link that doesn't fit is plain text: %s", async (html) => {
  expect(await pasteInto(`<p>${html}</p>`)).toEqual({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "t" }] }] });
});

test("a pasted document link that fits is kept, and a new tab with it", async () => {
  const doc = { relationTo: "authors", value: A };
  expect(await pasteInto(`<p><a data-doc='${JSON.stringify(doc)}' data-new-tab>t</a></p>`)).toEqual({
    type: "doc",
    content: [{ type: "paragraph", content: [{ type: "text", text: "t", marks: [{ type: "link", attrs: { doc, newTab: true } }] }] }],
  });
});

test("without a paste check, every embed and document link is dropped", async () => {
  const el = document.createElement("div");
  const editor = await createEditor(el, { value: { type: "doc", content: [{ type: "paragraph" }] }, onUserChange: () => {}, onContentError: () => {} });
  editors.push(editor);
  editor.view.pasteHTML(embed("relationship", { relationTo: "authors", value: A }) + `<p><a data-doc='{"relationTo":"authors","value":"${A}"}'>t</a></p>`);
  expect(canonical(normalise(editor.getJSON(), []))).toEqual({ type: "doc", content: [after, { type: "paragraph", content: [{ type: "text", text: "t" }] }] });
});

// A block whose fields hold every kind of value, rows and rich text of their own.
const leaf = { slug: "leaf", fields: [{ name: "t", type: "text" }] };
const deep = {
  name: "body",
  type: "richText",
  relationTo: ["authors"],
  blocks: [
    {
      slug: "cta",
      fields: [
        { name: "label", type: "text" },
        { name: "n", type: "number" },
        { name: "on", type: "checkbox" },
        { name: "tone", type: "select", options: ["calm", "loud"] },
        { name: "meta", type: "json" },
        { name: "author", type: "relationship", relationTo: "authors" },
        { name: "any", type: "relationship", relationTo: ["authors", "posts"], hasMany: true },
        { name: "rows", type: "array", fields: [{ name: "x", type: "text" }] },
        { name: "inner", type: "blocks", blocks: [leaf] },
        { name: "copy", type: "richText", relationTo: ["authors"], blocks: [leaf] },
        { name: "locked", type: "text", admin: { readOnly: true } },
        { name: "secret", type: "text", admin: { hidden: true } },
        { name: "worked", type: "text", computed: true },
        { name: "shown", type: "text", virtual: "author.name" },
      ],
    },
  ],
} as unknown as Field;
const dctx: PasteContext = { field: deep, schemas: [], path: "body" };
const cta = (fields: Record<string, unknown>) => pastedAttrs("block", { blockType: "cta", fields }, dctx);
const inner = (...content: JSONContent[]): JSONContent => ({ type: "doc", content });
const leafNode = (id?: string): JSONContent => ({ type: "block", attrs: { blockType: "leaf", ...(id && { id }), fields: { t: "x" } } });

test("block ids inside a block, in its rows and in its rich text, are dropped too", () => {
  expect(cta({ rows: [{ id: B, x: "a" }], inner: [{ id: B, blockType: "leaf", t: "b" }], copy: inner(leafNode(B)) })).toEqual({
    blockType: "cta",
    fields: { rows: [{ x: "a" }], inner: [{ blockType: "leaf", t: "b" }], copy: inner(leafNode()) },
  });
});

test("values of each kind that fit are kept, links as IDs", () => {
  const fields = { label: "a", n: 2, on: true, tone: "calm", meta: { a: [1] }, author: { id: A, name: "Ann" }, any: [{ relationTo: "posts", value: { id: M } }] };
  expect(cta(fields)).toEqual({ blockType: "cta", fields: { ...fields, author: A, any: [{ relationTo: "posts", value: M }] } });
});

test.each([
  ["label", { a: 1 }],
  ["label", ["x"]],
  ["n", "x"],
  ["n", Infinity],
  ["on", "true"],
  ["tone", "shout"],
  ["author", "."],
  ["author", { id: "../../x" }],
  ["any", [{ relationTo: "users", value: A }]],
  ["any", A],
  ["rows", "str"],
  ["rows", [{ x: 1 }]],
  ["inner", [{ blockType: "hero" }]],
  ["inner", [{ blockType: "leaf", t: { x: 1 } }]],
])("a block whose %s holds %j is dropped", (name, v) => {
  expect(cta({ [name]: v })).toBeNull();
});

test.each([
  ["a link to a collection it can't link to", inner({ type: "relationship", attrs: { relationTo: "posts", value: A } })],
  ["a link by something other than an ID", inner({ type: "relationship", attrs: { relationTo: "authors", value: "x" } })],
  ["a node type the server doesn't know", inner({ type: "script", content: [{ type: "text", text: "alert(1)" }] } as JSONContent)],
  ["a javascript: link", inner({ type: "paragraph", content: [{ type: "text", text: "t", marks: [{ type: "link", attrs: { href: "javascript:alert(1)" } }] }] })],
  ["a document link elsewhere", inner({ type: "paragraph", content: [{ type: "text", text: "t", marks: [{ type: "link", attrs: { doc: { relationTo: "users", value: A } } }] }] })],
  ["a block of a type it doesn't offer", inner({ type: "block", attrs: { blockType: "cta" } })],
  ["a block whose field doesn't fit", inner({ type: "block", attrs: { blockType: "leaf", fields: { t: 1 } } })],
  ["something other than a document", "x"],
])("a block whose rich text holds %s is dropped", (_, copy) => {
  expect(cta({ copy })).toBeNull();
});

test("rich text inside a block that fits is kept as its own field would store it", () => {
  const copy = inner({ type: "paragraph", content: [{ type: "text", text: "t", marks: [{ type: "link", attrs: { doc: { relationTo: "authors", value: { id: A } } } }] }] }, { type: "relationship", attrs: { relationTo: "authors", value: A } });
  expect(cta({ copy })?.fields).toEqual({
    copy: inner({ type: "paragraph", content: [{ type: "text", text: "t", marks: [{ type: "link", attrs: { doc: { relationTo: "authors", value: A } } }] }] }, { type: "relationship", attrs: { relationTo: "authors", value: A } }),
  });
});

test("values the form wouldn't send are left out: read-only, hidden, computed, virtual", () => {
  expect(cta({ label: "a", locked: "l", secret: "s", worked: "w", shown: "v" })).toEqual({ blockType: "cta", fields: { label: "a" } });
});

test("data nested too deep or too long is dropped before it's read, so the editor's JSON stays readable", async () => {
  const nested = (n: number) => "[".repeat(n) + '"x"' + "]".repeat(n);
  const el = document.createElement("div");
  el.setAttribute("data-attrs", `{"blockType":"cta","fields":{"meta":${nested(100_000)}}}`);
  expect(readData(el, "data-attrs")).toBeNull();
  el.setAttribute("data-attrs", `{"blockType":"cta","fields":{"meta":${nested(200)}}}`);
  expect(readData(el, "data-attrs")).toBeNull();
  el.setAttribute("data-attrs", `{"blockType":"cta","fields":{"meta":${nested(20)}}}`);
  expect(readData(el, "data-attrs")).not.toBeNull();
  el.setAttribute("data-attrs", JSON.stringify({ blockType: "cta", fields: { label: "x".repeat(1 << 20) } }));
  expect(readData(el, "data-attrs")).toBeNull();

  const editor = await open({ type: "doc", content: [{ type: "paragraph" }] }, deep);
  editor.view.pasteHTML(`<div class="rt-embed" data-type="block" data-attrs='{"blockType":"cta","fields":{"meta":${nested(100_000)}}}'>x</div><p>after</p>`);
  expect(() => JSON.stringify(editor.getJSON())).not.toThrow();
  expect(canonical(normalise(editor.getJSON(), [], deep))).toEqual({ type: "doc", content: [after] });
});

test("a copy carries a populated document by its ID and no block id", async () => {
  const source = await open(fixture.editorOutput);
  const dom = new DOMParser().parseFromString(copied(source), "text/html");
  const data = [...dom.querySelectorAll(".rt-embed")].map((el) => JSON.parse(el.getAttribute("data-attrs")!));
  expect(data[0]).toEqual({ relationTo: "authors", value: A });
  expect(data[1].value).toBe(M);
  expect(data[3]).toEqual({ blockType: "cta", fields: { label: "Go", author: { id: "0199d5c4-0000-7000-8000-0000000000b2", name: "Bo" } } });
  expect(JSON.parse(dom.querySelector("a")!.getAttribute("data-doc")!)).toEqual({ relationTo: "authors", value: A });
});

const nestedDoc: JSONContent = {
  type: "doc",
  content: [
    { type: "blockquote", content: [{ type: "relationship", attrs: { relationTo: "authors", value: A } }] },
    { type: "bulletList", content: [{ type: "listItem", content: [{ type: "paragraph", content: [{ type: "text", text: "i" }] }, { type: "upload", attrs: { relationTo: "media", value: M } }] }] },
    {
      type: "table",
      content: [{ type: "tableRow", content: [{ type: "tableCell", content: [{ type: "block", attrs: { blockType: "cta", id: B, fields: { label: "Go" } } }] }] }],
    },
  ],
};

test("embeds inside a quote, a list and a table survive a copy and paste", async () => {
  const source = await open(nestedDoc);
  const want = structuredClone(nestedDoc);
  delete want.content![2].content![0].content![0].content![0].attrs!.id;
  expect(await pasteInto(copied(source))).toEqual(want);
});

test("a copy from inside a list item, its open ends in data-pm-slice, keeps the embed", async () => {
  const source = await open(nestedDoc);
  let from = 0;
  let to = 0;
  source.state.doc.descendants((n, pos) => {
    if (n.isText && n.text === "i") from = pos;
    if (n.type.name === "upload") to = pos + n.nodeSize;
  });
  const html = new XMLSerializer().serializeToString(source.view.serializeForClipboard(source.state.doc.slice(from, to)).dom);
  expect(html).toMatch(/data-pm-slice="[1-9]/);
  const got = await pasteInto(html);
  expect(JSON.stringify(got)).toContain(JSON.stringify({ type: "upload", attrs: { relationTo: "media", value: M } }));
});

test("a paste or a copied drag drops block ids at every depth; only a move keeps them", async () => {
  const withIds: JSONContent = { type: "doc", content: [{ type: "block", attrs: { blockType: "cta", id: B, fields: { inner: [{ id: B, blockType: "leaf", t: "b" }], copy: inner(leafNode(B)) } } }] };
  const editor = await open(withIds, deep);
  const slice = editor.state.doc.slice(0, editor.state.doc.content.size);
  const attrs = (s: typeof slice) => s.content.firstChild!.attrs;
  expect(attrs(gatePasted(slice, () => true))).toEqual({ blockType: "cta", id: null, fields: { inner: [{ blockType: "leaf", t: "b" }], copy: inner(leafNode()) } });
  expect(attrs(gatePasted(slice, () => true, true))).toEqual(withIds.content![0].attrs);

  // The editor's own drag: what the drop says decides, as ProseMirror reads it.
  const view = editor.view as typeof editor.view & { dragging: unknown };
  const dropWith = (copy: boolean) => {
    const e = new Event("drop", { bubbles: true, cancelable: true });
    Object.assign(e, { altKey: copy, ctrlKey: copy });
    view.dom.dispatchEvent(e);
    view.dragging = { slice, move: !copy };
    let out = slice;
    view.someProp("transformPasted", (f) => void (out = f(out, view, false)));
    return attrs(out);
  };
  expect(dropWith(false).id).toBe(B);
  expect(dropWith(true).id).toBeNull();
});
