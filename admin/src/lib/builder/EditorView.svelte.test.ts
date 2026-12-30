// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, type Field, type Schema, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { createDraft, type Draft } from "./draft.svelte.ts";
import EditorView from "./EditorView.svelte";

// Counts the forms the view builds.
const forms = vi.hoisted(() => ({ made: 0 }));
vi.mock("#lib/form/form.svelte.ts", async (load) => {
  const real = await load<typeof import("#lib/form/form.svelte.ts")>();
  return { ...real, createForm: (...a: Parameters<typeof real.createForm>) => (forms.made++, real.createForm(...a)) };
});

// The editor view (D10): the real edit form, drawn from the draft, with writes off.

// jsdom lays nothing out; ProseMirror measures ranges when focus scrolls the caret into view.
Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList;
Range.prototype.getBoundingClientRect ??= () => new DOMRect();

const entry = (schema: Schema, dataOnly: Field[] = []): SchemaEntry => ({ id: schema.slug, schemaVersion: 3, builtin: false, dataOnly, schema });
const stored = entry({
  slug: "notes",
  labels: { singular: "Note", plural: "Notes" },
  fields: [{ name: "title", type: "text", label: "Title", required: true }],
});
const ACCESS = {
  collections: { notes: { read: true, create: true, fields: { title: { read: true } } }, comments: { read: true, fields: {} } },
  globals: {},
  schemas: true,
  users: false,
} as unknown as Access;

let calls: { method: string; url: string }[] = [];
/** Records what an upload would send; nothing leaves. */
class NoXhr {
  upload = {};
  open(method: string, url: string) {
    calls.push({ method, url });
  }
  setRequestHeader() {}
  send() {}
  abort() {}
}
beforeEach(() => {
  // jsdom has neither, and a view torn down after its test still calls them.
  Element.prototype.scrollIntoView = vi.fn();
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  calls = [];
  vi.stubGlobal("XMLHttpRequest", NoXhr);
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      calls.push({ method: init?.method ?? "GET", url: String(url) });
      return new Response(JSON.stringify({ docs: [], totalDocs: 0, hasNextPage: false }), { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  // Nothing in the session: whatever resolves comes from the draft and the world given.
  Object.assign(session, { schemas: [], access: structuredClone(ACCESS) });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function draw(draft: Draft, { world = [stored], baseline = stored as SchemaEntry | null, onselect = vi.fn(), hidden = false } = {}) {
  const props = $state({ draft, world, baseline, selected: null as Field | null, onselect, hidden });
  render(EditorView, { props });
  return props;
}

test("a block type, condition target and link target that exist only in the draft resolve", async () => {
  const draft = createDraft(stored);
  draft.schema.labels = { singular: "Memo", plural: "Memos" };
  draft.schema.fields.push(
    { name: "kind", type: "select", label: "Kind", options: ["video", "text"] },
    { name: "link", type: "url", label: "Link", admin: { condition: { field: "kind", equals: "video" } } },
    { name: "parent", type: "relationship", label: "Parent", relationTo: "notes" },
    {
      name: "layout",
      type: "blocks",
      label: "Layout",
      blocks: [{ slug: "hero", fields: [{ name: "heading", type: "text", label: "Heading" }] }],
      default: [{ blockType: "hero", heading: "Hi" }],
    },
  );
  draw(draft);
  const view = await screen.findByRole("region", { name: "Editor view: how writers see Memos" });
  expect((within(view).getByLabelText("Heading") as HTMLInputElement).value).toBe("Hi");
  expect(within(view).getByPlaceholderText("Search Memos")).toBeTruthy();
  expect(within(view).queryByLabelText("Link")).toBeNull();
  await fireEvent.change(within(view).getByLabelText("Kind"), { target: { value: "video" } });
  expect(within(view).getByLabelText("Link")).toBeTruthy();
});

test("nothing typed is ever sent", async () => {
  const pics = entry({ slug: "pics", labels: { singular: "Picture", plural: "Pictures" }, fields: [], upload: { mimeTypes: ["image/*"] } });
  session.access!.collections.pics = { read: true, create: true, fields: {} } as never;
  const draft = createDraft(stored);
  draft.schema.fields.push({ name: "body", type: "richText", label: "Body", upload: { collections: { pics: {} } } });
  draw(draft, { world: [stored, pics] });
  // A pasted image would upload at once in a real form.
  const box = await screen.findByRole("textbox", { name: "Body" });
  const paste = new Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(paste, "clipboardData", { value: { files: [new File(["x"], "cat.png", { type: "image/png" })], getData: () => "", types: ["Files"] } });
  box.dispatchEvent(paste);
  await new Promise((r) => setTimeout(r, 10));
  expect(calls.filter((c) => c.method !== "GET")).toEqual([]);
  expect(await screen.findByText("Works on real notes")).toBeTruthy();
  const title = (await screen.findByLabelText(/^Title/)) as HTMLInputElement;
  title.focus();
  await fireEvent.input(title, { target: { value: "Hello" } });
  await fireEvent.keyDown(title, { key: "s", ctrlKey: true });
  await fireEvent.blur(title);
  expect(title.value).toBe("Hello");
  expect(calls.filter((c) => c.method !== "GET")).toEqual([]);
});

test("writes are disabled with Works on real notes", async () => {
  const draft = createDraft(stored);
  draft.schema.fields.push(
    { name: "parent", type: "relationship", label: "Parent", relationTo: "notes" },
    { name: "replies", type: "join", label: "Replies", collection: "comments", on: "note" },
  );
  const comments = entry({ slug: "comments", labels: { singular: "Comment", plural: "Comments" }, fields: [{ name: "note", type: "relationship", relationTo: "notes" }] });
  draw(draft, { world: [stored, comments] });
  const add = await screen.findByRole("button", { name: "Add new Note" });
  expect((add as HTMLButtonElement).disabled).toBe(true);
  expect(document.getElementById(add.getAttribute("aria-describedby")!)?.textContent).toBe("Works on real notes");
  expect(screen.getByText("Lists the Comments that link here, once saved")).toBeTruthy();
  // The publish box is there, every control in it off.
  expect(screen.getByText("sample only")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Create" }).matches(":disabled")).toBe(true);
});

test("Upload new is disabled with Works on real notes", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  const pics = entry({ slug: "pics", labels: { singular: "Picture", plural: "Pictures" }, fields: [], upload: {} });
  session.access!.collections.pics = { read: true, create: true, fields: {} } as never;
  const draft = createDraft(stored);
  draft.schema.fields.push({ name: "cover", type: "upload", label: "Cover", relationTo: "pics" });
  draw(draft, { world: [stored, pics] });
  await fireEvent.click(await screen.findByRole("button", { name: "Choose from library" }));
  const upload = within(await screen.findByRole("dialog")).getByRole("button", { name: "Upload new" });
  expect((upload as HTMLButtonElement).disabled).toBe(true);
  expect(document.getElementById(upload.getAttribute("aria-describedby")!)?.textContent).toBe("Works on real notes");
});

test("values typed survive an unrelated draft edit", async () => {
  vi.useFakeTimers();
  const draft = createDraft(stored);
  draw(draft);
  await vi.advanceTimersByTimeAsync(0);
  const title = screen.getByLabelText(/^Title/) as HTMLInputElement;
  await fireEvent.input(title, { target: { value: "Kept" } });
  draft.schema.fields.push({ name: "summary", type: "text", label: "Summary", default: "Short" });
  // Not before the pause after typing.
  await vi.advanceTimersByTimeAsync(100);
  expect(screen.queryByLabelText("Summary")).toBeNull();
  await vi.advanceTimersByTimeAsync(100);
  expect((screen.getByLabelText("Summary") as HTMLInputElement).value).toBe("Short");
  expect((screen.getByLabelText(/^Title/) as HTMLInputElement).value).toBe("Kept");
  // A field whose kind changed starts again from its default.
  draft.schema.fields[0].type = "textarea";
  await vi.advanceTimersByTimeAsync(200);
  expect(screen.getByLabelText(/^Title/).tagName).toBe("TEXTAREA");
  expect((screen.getByLabelText(/^Title/) as HTMLTextAreaElement).value).toBe("");
});

test("required shows on blur, as a writer sees it", async () => {
  draw(createDraft(stored));
  const title = (await screen.findByLabelText(/^Title/)) as HTMLInputElement;
  title.focus();
  await fireEvent.focusOut(title);
  expect(screen.getByText(/Title.*required/i)).toBeTruthy();
});

test("Edit field selects the row; a selected field is outlined", async () => {
  const draft = createDraft(stored);
  const onselect = vi.fn();
  const props = draw(draft, { onselect });
  const edit = await screen.findByRole("button", { name: "Edit field Title" });
  edit.focus();
  await fireEvent.click(edit);
  expect(onselect).toHaveBeenCalledWith(draft.schema.fields[0]);
  props.selected = draft.schema.fields[0];
  await vi.waitFor(() => expect(edit.closest(".selected")).toBeTruthy());
});

test("a link target nobody may create in still shows Add new, off with its reason", async () => {
  const draft = createDraft(stored);
  draft.schema.fields.push({ name: "reply", type: "relationship", label: "Reply", relationTo: "comments" });
  const comments = entry({ slug: "comments", labels: { singular: "Comment", plural: "Comments" }, fields: [] });
  draw(draft, { world: [stored, comments] });
  const add = await screen.findByRole("button", { name: "Add new Comment" });
  expect((add as HTMLButtonElement).disabled).toBe(true);
  expect(document.getElementById(add.getAttribute("aria-describedby")!)?.textContent).toBe("Works on real notes");
});

test("a global shows its edit screen: its name, and the publish box as on a saved one, off", async () => {
  const site = entry({
    slug: "site",
    kind: "global",
    labels: { singular: "Site settings" },
    fields: [
      { name: "name", type: "text", label: "Name", default: "Mine" },
      { name: "owner", type: "relationship", label: "Owner", relationTo: "users", default: "$user.id" },
    ],
  });
  draw(createDraft(site), { world: [site], baseline: site });
  const view = await screen.findByRole("region", { name: "Editor view: how writers see Site settings" });
  expect(within(view).getByRole("heading", { name: "Site settings" })).toBeTruthy();
  expect((within(view).getByLabelText("Name") as HTMLInputElement).value).toBe("Mine");
  // Edit, not create: the server doesn't fill the owner on a global's save.
  expect(within(view).queryByDisplayValue("You (set on save)")).toBeNull();
  const save = within(view).getByRole("button", { name: "Save" });
  expect(save.matches(":disabled")).toBe(true);
});

test("a shared block shows one row of a Flexible content field, resolved from the draft, with no publish box", async () => {
  const cta = entry({ slug: "cta", kind: "block", labels: { singular: "Call to action", plural: "Calls to action" }, fields: [{ name: "text", type: "text", label: "Button text" }] });
  const draft = createDraft(cta);
  draft.schema.fields.push({ name: "link", type: "url", label: "Link" });
  draw(draft, { world: [cta], baseline: cta });
  const view = await screen.findByRole("region", { name: "Editor view: how writers see Call to action" });
  expect(within(view).getByLabelText("Button text")).toBeTruthy();
  // Only the draft has Link: the row's block is the draft, not what's stored.
  expect(within(view).getByLabelText("Link")).toBeTruthy();
  expect(within(view).queryByText("sample only")).toBeNull();
});

test("a collapsible keeps its open state when the fields are reordered", async () => {
  vi.useFakeTimers();
  const draft = createDraft(stored);
  draft.schema.fields.push(
    { type: "collapsible", label: "First", fields: [{ name: "a", type: "text", label: "A" }] },
    { type: "collapsible", label: "Second", fields: [{ name: "b", type: "text", label: "B" }] },
  );
  draw(draft);
  await vi.advanceTimersByTimeAsync(0);
  await fireEvent.click(screen.getByRole("button", { name: "First" }));
  expect(screen.getByRole("button", { name: "First" }).getAttribute("aria-expanded")).toBe("false");
  draft.schema.fields.splice(1, 2, draft.schema.fields[2], draft.schema.fields[1]);
  await vi.advanceTimersByTimeAsync(200);
  expect(screen.getByRole("button", { name: "First" }).getAttribute("aria-expanded")).toBe("false");
  expect(screen.getByRole("button", { name: "Second" }).getAttribute("aria-expanded")).toBe("true");
});

test("a link that turns into an upload is drawn afresh", async () => {
  vi.useFakeTimers();
  const pics = entry({ slug: "pics", labels: { singular: "Picture", plural: "Pictures" }, fields: [], upload: {} });
  session.access!.collections.pics = { read: true, fields: {} } as never;
  const draft = createDraft(stored);
  draft.schema.fields.push({ name: "cover", type: "relationship", label: "Cover", relationTo: "pics" });
  draw(draft, { world: [stored, pics] });
  await vi.advanceTimersByTimeAsync(0);
  const before = screen.getByPlaceholderText("Search Pictures");
  draft.schema.fields[1].type = "upload";
  await vi.advanceTimersByTimeAsync(200);
  expect(screen.getByPlaceholderText("Search Pictures")).not.toBe(before);
});

test("a check's message goes with its field", async () => {
  vi.useFakeTimers();
  const draft = createDraft(stored);
  draw(draft);
  await vi.advanceTimersByTimeAsync(0);
  const title = screen.getByLabelText(/^Title/) as HTMLInputElement;
  title.focus();
  await fireEvent.focusOut(title);
  expect(screen.getByText(/Title.*required/i)).toBeTruthy();
  draft.schema.fields.splice(0, 1);
  await vi.advanceTimersByTimeAsync(200);
  draft.schema.fields.push({ name: "title", type: "text", label: "Title" });
  await vi.advanceTimersByTimeAsync(200);
  expect(screen.queryByText(/required/i)).toBeNull();
});

test("selecting a field the view can't scroll to brings it into sight", async () => {
  const into = vi.fn();
  Element.prototype.scrollIntoView = into;
  const draft = createDraft(stored);
  const props = draw(draft);
  await screen.findByLabelText(/^Title/);
  props.selected = draft.schema.fields[0];
  await vi.waitFor(() => expect(into).toHaveBeenCalledWith({ block: "nearest" }));
});

test("a selected field is brought into sight once it's drawn, not again at each redraw", async () => {
  // A redraw that moved the page while a click was half done lost the click (review.spec, webkit).
  vi.useFakeTimers();
  const into = vi.fn();
  Element.prototype.scrollIntoView = into;
  const draft = createDraft(stored);
  const props = draw(draft);
  await vi.advanceTimersByTimeAsync(0);
  // A field just added: its frame is drawn after the pause, and comes into sight then.
  draft.schema.fields.push({ name: "extra", type: "text", label: "Extra" });
  props.selected = draft.schema.fields[1];
  await vi.advanceTimersByTimeAsync(200);
  expect(into).toHaveBeenCalledTimes(1);
  // Typing in its settings redraws the view; the page stays where the settings are.
  draft.schema.fields[1].label = "Extra two";
  await vi.advanceTimersByTimeAsync(200);
  expect(screen.getByLabelText("Extra two")).toBeTruthy();
  expect(into).toHaveBeenCalledTimes(1);
  // Picked again after closing, it comes into sight again.
  props.selected = null;
  await vi.advanceTimersByTimeAsync(0);
  props.selected = draft.schema.fields[1];
  await vi.advanceTimersByTimeAsync(0);
  expect(into).toHaveBeenCalledTimes(2);
});

test("a field in a row takes its width as its column, framed as it is here", async () => {
  const draft = createDraft(stored);
  draft.schema.fields.push({ type: "row", fields: [{ name: "first", type: "text", label: "First", admin: { width: "30%" } }, { name: "last", type: "text", label: "Last" }] });
  draw(draft);
  const first = await screen.findByLabelText("First");
  expect(getComputedStyle(first.closest(".field") as HTMLElement).maxWidth).toBe("none");
});

test("renaming a shared block's slug keeps its sample row and what was typed in it", async () => {
  vi.useFakeTimers();
  const cta = entry({ slug: "cta", kind: "block", labels: { singular: "Call to action" }, fields: [{ name: "text", type: "text", label: "Button text" }] });
  const draft = createDraft(null, structuredClone(cta.schema));
  draw(draft, { world: [], baseline: null });
  await vi.advanceTimersByTimeAsync(0);
  await fireEvent.input(screen.getByLabelText("Button text"), { target: { value: "Buy" } });
  draft.schema.slug = "promo";
  await vi.advanceTimersByTimeAsync(200);
  expect((screen.getByLabelText("Button text") as HTMLInputElement).value).toBe("Buy");
});

test("sidebar fields keep their editors' state when reordered", async () => {
  vi.useFakeTimers();
  const draft = createDraft(stored);
  const side = { position: "sidebar" };
  draft.schema.fields.push(
    { type: "collapsible", label: "First", admin: side, fields: [{ name: "a", type: "text", label: "A" }] },
    { type: "collapsible", label: "Second", admin: side, fields: [{ name: "b", type: "text", label: "B" }] },
  );
  draw(draft);
  await vi.advanceTimersByTimeAsync(0);
  await fireEvent.click(screen.getByRole("button", { name: "First" }));
  draft.schema.fields.splice(1, 2, draft.schema.fields[2], draft.schema.fields[1]);
  await vi.advanceTimersByTimeAsync(200);
  expect(screen.getByRole("button", { name: "First" }).getAttribute("aria-expanded")).toBe("false");
  expect(screen.getByRole("button", { name: "Second" }).getAttribute("aria-expanded")).toBe("true");
});

test("hidden, the view builds no form; shown, it draws the draft at once", async () => {
  vi.useFakeTimers();
  try {
    forms.made = 0;
    const draft = createDraft(stored);
    const props = draw(draft, { hidden: true });
    draft.schema.fields.push({ name: "subtitle", type: "text", label: "Subtitle" });
    await vi.advanceTimersByTimeAsync(200);
    expect(forms.made).toBe(0);
    props.hidden = false;
    await vi.advanceTimersByTimeAsync(0);
    expect(forms.made).toBe(1);
    expect(screen.getByRole("textbox", { name: "Subtitle" })).toBeTruthy();
  } finally {
    vi.useRealTimers();
  }
});
