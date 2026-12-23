// @vitest-environment jsdom
import type { Editor, JSONContent } from "@tiptap/core";
import { afterEach, expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { createEditor } from "./editor.ts";
import field from "./field.json";
import fixture from "./fixtures/embedded-nodes.json";
import { canonical, normalise } from "./normalise.ts";
import { type PasteContext, pastedAttrs } from "./pasted.ts";

const body = field as Field;
const A = "0199d5c4-0000-7000-8000-0000000000b1";
const M = "0199d5c4-0000-7000-8000-0000000000d1";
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
  const attrs = { blockType: "cta", id: "0199d5c4-0000-7000-8000-0000000000c1", fields: { label: "Go", author: { id: A, name: "<b>Spoof</b>" }, admin: true, __proto__: { x: 1 } } };
  expect(pastedAttrs("block", JSON.parse(JSON.stringify(attrs)), ctx)).toEqual({ blockType: "cta", fields: { label: "Go", author: A } });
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

test("markup in an embed's data stays data on the clipboard", async () => {
  const source = await open({ type: "doc", content: [{ type: "block", attrs: { blockType: "cta", fields: { label: `'"><img src=x onerror=alert(1)>` } } }] });
  const html = copied(source);
  expect(new DOMParser().parseFromString(html, "text/html").querySelectorAll("img")).toHaveLength(0);
  expect((await pasteInto(html)).content?.[0]).toEqual({ type: "block", attrs: { blockType: "cta", fields: { label: `'"><img src=x onerror=alert(1)>` } } });
});

test("without a paste check, every embed and document link is dropped", async () => {
  const el = document.createElement("div");
  const editor = await createEditor(el, { value: { type: "doc", content: [{ type: "paragraph" }] }, onUserChange: () => {}, onContentError: () => {} });
  editors.push(editor);
  editor.view.pasteHTML(embed("relationship", { relationTo: "authors", value: A }) + `<p><a data-doc='{"relationTo":"authors","value":"${A}"}'>t</a></p>`);
  expect(canonical(normalise(editor.getJSON(), []))).toEqual({ type: "doc", content: [after, { type: "paragraph", content: [{ type: "text", text: "t" }] }] });
});
