// @vitest-environment jsdom
import type { Editor, JSONContent } from "@tiptap/core";
import { cleanup, fireEvent, screen, within } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { renderField } from "#lib/fields/test-utils.svelte.ts";
import { type Access, session } from "#lib/session.svelte.ts";

// A pasted file's upload, held until the test lets it land.
const upload = vi.hoisted(() => ({ done: (() => {}) as (doc: Record<string, unknown>) => void }));
vi.mock("#lib/media/upload.ts", async (actual) => ({
  ...(await actual<typeof import("#lib/media/upload.ts")>()),
  sendFile: () => new Promise((resolve) => (upload.done = resolve)),
}));

// jsdom lays nothing out; ProseMirror measures ranges when focus scrolls the caret into view.
Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList;
Range.prototype.getBoundingClientRect ??= () => new DOMRect();

const A1 = "0193a5b2-7c1d-7000-8000-0000000000a1";
const para = (text: string): JSONContent => ({ type: "paragraph", content: [{ type: "text", text }] });
const doc = (...content: JSONContent[]): JSONContent => ({ type: "doc", content });

beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => new Response(JSON.stringify({ docs: [{ id: A1, title: "Hello" }], totalDocs: 1 }), { headers: { "content-type": "application/json" } })),
  );
  Object.assign(session, {
    access: { collections: { articles: { read: true, create: true, update: true, delete: true, fields: { title: { read: true } } } }, globals: {}, users: true } as unknown as Access,
    schemas: [{ id: "articles", schemaVersion: 1, builtin: false, schema: { slug: "articles", admin: { useAsTitle: "title" }, fields: [{ name: "title", type: "text" }] }, dataOnly: [] }],
  });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Object.assign(session, { access: null, schemas: [] });
});

const editorOf = (box: HTMLElement) => (box as HTMLElement & { editor: Editor }).editor;
const toolbar = () => screen.findByRole("toolbar", { name: "Thing formatting" });
const names = (bar: HTMLElement) => [...bar.querySelectorAll<HTMLElement>("button, select")].filter((b) => !b.closest("[hidden]")).map((b) => b.getAttribute("aria-label") ?? b.textContent?.trim());

test("the toolbar holds D17's controls in order, each only when its feature is on", async () => {
  renderField("richText", { relationTo: ["articles"], blocks: [{ slug: "cta", fields: [] }] }, doc(para("a")));
  expect(names(await toolbar())).toEqual([
    "Bold",
    "Italic",
    "Underline",
    "Strikethrough",
    "Code",
    "Subscript",
    "Superscript",
    "Text style",
    "Bullet list",
    "Numbered list",
    "Task list",
    "Quote",
    "Code block",
    "Horizontal line",
    "Link",
    "Table",
    "Insert",
  ]);
  cleanup();
  renderField("richText", { features: ["italic", "bold", "link", "orderedList"] }, doc(para("a")));
  expect(names(await toolbar())).toEqual(["Bold", "Italic", "Numbered list", "Link"]);
});

test("one stop in the tab order; arrow keys, Home and End move along it", async () => {
  renderField("richText", { features: ["bold", "italic", "heading", "link"] }, doc(para("a")));
  const bar = await toolbar();
  const stops = () => [...bar.querySelectorAll<HTMLElement>("[tabindex='0']")];
  expect(stops().map((b) => b.getAttribute("aria-label"))).toEqual(["Bold"]);
  const bold = within(bar).getByRole("button", { name: "Bold" });
  bold.focus();
  await fireEvent.keyDown(bold, { key: "ArrowRight" });
  expect(document.activeElement).toBe(within(bar).getByRole("button", { name: "Italic" }));
  await fireEvent.keyDown(document.activeElement!, { key: "End" });
  expect(document.activeElement).toBe(within(bar).getByRole("button", { name: "Link" }));
  await fireEvent.keyDown(document.activeElement!, { key: "ArrowRight" });
  expect(document.activeElement).toBe(bold);
  // The select takes Left and Right as moves too, never as a change of style.
  const style = within(bar).getByRole("combobox", { name: "Text style" });
  style.focus();
  await fireEvent.keyDown(style, { key: "ArrowLeft" });
  expect(document.activeElement).toBe(within(bar).getByRole("button", { name: "Italic" }));
  expect(stops()).toEqual([document.activeElement]);
});

test("toggles say whether they're on, with their shortcut", async () => {
  renderField("richText", {}, doc({ type: "paragraph", content: [{ type: "text", text: "a" }, { type: "text", text: "b", marks: [{ type: "bold" }] }] }));
  const bar = await toolbar();
  const box = screen.getByRole("textbox", { name: "Thing" });
  const bold = within(bar).getByRole("button", { name: "Bold" });
  expect(bold.getAttribute("aria-keyshortcuts")).toMatch(/^(Control|Meta)\+B$/);
  expect(bold.getAttribute("aria-pressed")).toBe("false");
  editorOf(box).commands.setTextSelection(3);
  await vi.waitFor(() => expect(bold.getAttribute("aria-pressed")).toBe("true"));
  expect(within(bar).getByRole("button", { name: "Italic" }).getAttribute("aria-pressed")).toBe("false");
});

test("a toolbar edit made before the editor had focus counts as the user's", async () => {
  const r = renderField("richText", { features: ["bulletList"] }, doc(para("a")));
  const list = within(await toolbar()).getByRole("button", { name: "Bullet list" });
  await fireEvent.pointerDown(list);
  await fireEvent.click(list);
  await vi.waitFor(() =>
    expect(r.emitted()).toEqual(doc({ type: "bulletList", content: [{ type: "listItem", content: [para("a")] }] })),
  );
});

test("using the toolbar without changing anything writes nothing", async () => {
  const stored = doc(para("a"));
  const edited = vi.fn();
  const r = renderField("richText", { relationTo: ["articles"], blocks: [{ slug: "cta", fields: [] }] }, structuredClone(stored), { context: { edited } });
  const bar = await toolbar();
  const insert = within(bar).getByRole("button", { name: "Insert" });
  await fireEvent.pointerDown(insert);
  await fireEvent.click(insert);
  expect(insert.getAttribute("aria-expanded")).toBe("true");
  await fireEvent.keyDown(insert, { key: "Escape" });
  expect(insert.getAttribute("aria-expanded")).toBe("false");
  const style = within(bar).getByRole("combobox", { name: "Text style" });
  await fireEvent.pointerDown(style);
  style.focus();
  const link = within(bar).getByRole("button", { name: "Link" });
  await fireEvent.pointerDown(link);
  await fireEvent.click(link);
  await fireEvent.click(within(await screen.findByRole("dialog", { name: "Link" })).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(r.emitted()).toEqual(stored);
  expect(edited).not.toHaveBeenCalled();
});

test("Insert leaves out a block type or upload collection the field mustn't gain", async () => {
  const fieldState = () => ({ readOnly: false, errors: [], access: { create: true, update: true }, locked: { blocks: ["hero"], uploads: [] } });
  renderField("richText", { blocks: [{ slug: "cta", fields: [] }, { slug: "hero", fields: [] }] }, doc(para("a")), { fieldState });
  const insert = within(await toolbar()).getByRole("button", { name: "Insert" });
  await fireEvent.pointerDown(insert);
  await fireEvent.click(insert);
  expect(screen.getByRole("button", { name: "Cta" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Hero" })).toBeNull();
});

test("the link dialog takes only what the server takes, and sets newTab", async () => {
  const r = renderField("richText", {}, doc(para("ab")));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  editorOf(box).commands.setTextSelection({ from: 1, to: 3 });
  await fireEvent.click(within(await toolbar()).getByRole("button", { name: "Link" }));
  const dialog = await screen.findByRole("dialog", { name: "Link" });
  const tabs = within(dialog).getAllByRole("tab");
  expect(tabs.map((t) => [t.textContent, t.getAttribute("aria-selected")])).toEqual([
    ["Web address", "true"],
    ["Link to a document", "false"],
  ]);
  const address = within(dialog).getByRole("textbox", { name: "Web address" });
  for (const bad of ["javascript:alert(1)", "java\tscript:x", "//evil.example", "data:text/html,x"]) {
    await fireEvent.input(address, { target: { value: bad } });
    await fireEvent.click(within(dialog).getByRole("button", { name: "Add link" }));
    expect(within(dialog).getByText("Use an address that starts with http://, https://, mailto:, tel:, / or #.")).toBeTruthy();
    expect(r.emitted()).toEqual(doc(para("ab")));
  }
  await fireEvent.input(address, { target: { value: "https://example.com" } });
  await fireEvent.click(within(dialog).getByRole("checkbox", { name: "Open in a new tab" }));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add link" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(r.emitted()).toEqual(doc({ type: "paragraph", content: [{ type: "text", text: "ab", marks: [{ type: "link", attrs: { href: "https://example.com", newTab: true } }] }] }));
});

test("the link bar opens only http(s) addresses, in a new tab without an opener", async () => {
  const link = (href: string) => ({ type: "paragraph", content: [{ type: "text", text: "ab", marks: [{ type: "link", attrs: { href } }] }] });
  renderField("richText", {}, doc(link("https://example.com/a"), link("mailto:a@example.com")));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  editorOf(box).commands.setTextSelection(2);
  const open = await screen.findByRole("link", { name: /Open/ });
  expect(open.getAttribute("href")).toBe("https://example.com/a");
  expect(open.getAttribute("target")).toBe("_blank");
  expect(open.getAttribute("rel")).toBe("noopener noreferrer");
  editorOf(box).commands.setTextSelection(6);
  await vi.waitFor(() => expect(screen.queryByRole("link", { name: /Open/ })).toBeNull());
  expect(screen.getByText("mailto:a@example.com")).toBeTruthy();
});

test("a relationship node shows its title as text and writes nothing", async () => {
  const stored = doc({ type: "relationship", attrs: { relationTo: "articles", value: A1 } });
  const links = new SvelteMap([[`articles:${A1}`, { title: '<img src=x onerror="alert(1)">' }]]);
  const r = renderField("richText", { relationTo: ["articles"] }, structuredClone(stored), { links });
  await screen.findByRole("textbox", { name: "Thing" });
  const title = await screen.findByText('<img src=x onerror="alert(1)">');
  expect(title.querySelector("img")).toBeNull();
  // Named, and removable by keyboard.
  expect(screen.getByRole("button", { name: /^Remove/ })).toBeTruthy();
  await new Promise((r) => setTimeout(r, 50));
  expect(r.emitted()).toEqual(stored);
});

test("a block node's fields edit through the form and show their errors", async () => {
  const stored = doc({ type: "block", attrs: { blockType: "cta", fields: { label: "Go" } } });
  const field = { blocks: [{ slug: "cta", labels: { singular: "Call to action" }, fields: [{ name: "label", type: "text", label: "Label" }] }] };
  const r = renderField("richText", field, structuredClone(stored), {
    fieldState: (_f, p) => ({ readOnly: false, errors: p === "f.content.0.attrs.fields.label" ? ["is too short"] : [], access: { create: true, update: true } }),
  });
  await screen.findByRole("textbox", { name: "Thing" });
  const label = await screen.findByRole("textbox", { name: "Label" });
  expect(label.getAttribute("aria-invalid")).toBe("true");
  expect(r.emitted()).toEqual(stored);
  label.focus();
  await fireEvent.input(label, { target: { value: "Go now" } });
  await vi.waitFor(() => expect(r.emitted()).toEqual(doc({ type: "block", attrs: { blockType: "cta", fields: { label: "Go now" } } })));
  expect(screen.getByRole("button", { name: "Remove Call to action" })).toBeTruthy();
});

test("block nodes move and go by their buttons, a press being the user's edit even without focus", async () => {
  const block = (blockType: string) => ({ type: "block", attrs: { blockType } });
  const field = { blocks: [{ slug: "a", labels: { singular: "Alpha" }, fields: [] }, { slug: "b", labels: { singular: "Beta" }, fields: [] }] };
  const r = renderField("richText", field, doc(block("a"), block("b")));
  await screen.findByRole("textbox", { name: "Thing" });
  const down = await screen.findByRole("button", { name: "Move Alpha down" });
  expect(screen.getByRole("button", { name: "Move Alpha up" }).hasAttribute("disabled")).toBe(true);
  await fireEvent.click(down);
  await vi.waitFor(() => expect(r.emitted()).toEqual(doc(block("b"), block("a"))));
  await fireEvent.click(screen.getByRole("button", { name: "Remove Beta" }));
  await vi.waitFor(() => expect(r.emitted()).toEqual(doc(block("a"))));
});

test("a pasted image lands where it was pasted, though text was typed before it meanwhile", async () => {
  const P1 = "0193a5b2-7c1d-7000-8000-0000000000c1";
  Object.assign(session, {
    access: { collections: { pics: { read: true, create: true, update: true, delete: true, fields: {} } }, globals: {}, users: true } as unknown as Access,
    schemas: [{ id: "pics", schemaVersion: 1, builtin: false, schema: { slug: "pics", upload: { mimeTypes: ["image/*"] }, fields: [] }, dataOnly: [] }],
  });
  const r = renderField("richText", { relationTo: ["pics"], upload: { collections: { pics: {} } } }, doc(para("abc")));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  const editor = editorOf(box);
  editor.commands.setTextSelection(4);
  const paste = new Event("paste", { bubbles: true, cancelable: true });
  const file = new File(["x"], "cat.png", { type: "image/png" });
  Object.defineProperty(paste, "clipboardData", { value: { files: [file], getData: () => "", types: ["Files"] } });
  box.dispatchEvent(paste);
  await screen.findByText("Uploading cat.png to Pics…");
  editor.commands.insertContentAt(1, "X");
  upload.done({ id: P1, filename: "cat.png" });
  await vi.waitFor(() => expect(r.emitted()).toEqual(doc(para("Xabc"), { type: "upload", attrs: { relationTo: "pics", value: P1 } })));
});

test("a style picked by keyboard keeps focus on the list; one picked by pointer goes back to the text", async () => {
  renderField("richText", { features: ["heading"] }, doc(para("ab")));
  const box = await screen.findByRole("textbox", { name: "Thing" });
  const style = within(await toolbar()).getByRole("combobox", { name: "Text style" }) as HTMLSelectElement;

  // Firefox and Safari change a closed list on each arrow or letter: focus must stay to go on.
  style.focus();
  await fireEvent.keyDown(style, { key: "h" });
  await fireEvent.change(style, { target: { value: "h1" } });
  expect(editorOf(box).getJSON().content?.[0]).toMatchObject({ type: "heading", attrs: { level: 1 } });
  expect(document.activeElement).toBe(style);

  // Picked from the open list with a pointer: the choice is made, so back to writing.
  await fireEvent.pointerDown(style);
  style.focus();
  await fireEvent.change(style, { target: { value: "h2" } });
  expect(editorOf(box).getJSON().content?.[0]).toMatchObject({ type: "heading", attrs: { level: 2 } });
  // TipTap focuses on the next frame.
  await vi.waitFor(() => expect(box.contains(document.activeElement)).toBe(true));

  // A key after a pointer counts as the keyboard again.
  style.focus();
  await fireEvent.keyDown(style, { key: "p" });
  await fireEvent.change(style, { target: { value: "p" } });
  expect(document.activeElement).toBe(style);

  // A touch pick stays on the list, under a wheel that may still be open.
  await fireEvent.pointerDown(style, { pointerType: "touch" });
  await fireEvent.change(style, { target: { value: "h3" } });
  // TipTap would move focus a frame later, so give it the frames before looking.
  await new Promise((r) => setTimeout(r, 50));
  expect(document.activeElement).toBe(style);
});

test("in a table, Table opens what changes it: rows, columns, the header row, the table", async () => {
  const r = renderField("richText", {}, doc(para("a")));
  const bar = await toolbar();
  await fireEvent.click(within(bar).getByRole("button", { name: "Table" }));
  const shape = () => {
    const table = (r.emitted() as JSONContent).content!.find((n) => n.type === "table");
    return table ? [table.content!.length, table.content![0].content!.length, table.content![0].content![0].type] : null;
  };
  expect(shape()).toEqual([3, 3, "tableHeader"]);
  // The caret is in the new table, so Table is now a menu.
  const menu = within(bar).getByRole("button", { name: "Table" });
  expect(menu.getAttribute("aria-expanded")).toBe("false");
  const pick = async (name: string) => {
    await fireEvent.click(menu);
    await fireEvent.click(within(bar).getByRole("button", { name }));
  };
  await pick("Add row below");
  expect(shape()).toEqual([4, 3, "tableHeader"]);
  await pick("Add column right");
  expect(shape()).toEqual([4, 4, "tableHeader"]);
  await pick("Delete column");
  // The caret is in the header row, which goes.
  await pick("Delete row");
  expect(shape()).toEqual([3, 3, "tableCell"]);
  await fireEvent.click(menu);
  expect(within(bar).getByRole("button", { name: "Header row" }).getAttribute("aria-pressed")).toBe("false");
  await fireEvent.click(within(bar).getByRole("button", { name: "Header row" }));
  expect(shape()).toEqual([3, 3, "tableHeader"]);
  await fireEvent.click(menu);
  expect(within(bar).getByRole("button", { name: "Header row" }).getAttribute("aria-pressed")).toBe("true");
  await fireEvent.keyDown(within(bar).getByRole("button", { name: "Header row" }), { key: "Escape" });
  // Escape closes the menu and gives focus back to its button.
  await fireEvent.click(menu);
  await fireEvent.keyDown(within(bar).getByRole("button", { name: "Delete table" }), { key: "Escape" });
  expect(menu.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(menu);
  await pick("Delete table");
  expect(shape()).toBeNull();
  expect(within(bar).getByRole("button", { name: "Table" }).getAttribute("aria-expanded")).toBeNull();
});
