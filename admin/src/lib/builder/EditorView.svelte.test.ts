// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, type Field, type Schema, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { createDraft, type Draft } from "./draft.svelte.ts";
import EditorView from "./EditorView.svelte";

// The editor view (D10): the real edit form, drawn from the draft, with writes off.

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
beforeEach(() => {
  calls = [];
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

function draw(draft: Draft, { world = [stored], baseline = stored as SchemaEntry | null, onselect = vi.fn() } = {}) {
  const props = $state({ draft, world, baseline, selected: null as Field | null, onselect });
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
  draw(createDraft(stored));
  const title = (await screen.findByLabelText(/^Title/)) as HTMLInputElement;
  title.focus();
  await fireEvent.input(title, { target: { value: "Hello" } });
  await fireEvent.keyDown(title, { key: "s", ctrlKey: true });
  await fireEvent.blur(title);
  expect(title.value).toBe("Hello");
  expect(calls.filter((c) => c.method !== "GET")).toEqual([]);
});

test("writes are disabled with Works on real posts", async () => {
  const draft = createDraft(stored);
  draft.schema.fields.push(
    { name: "parent", type: "relationship", label: "Parent", relationTo: "notes" },
    { name: "replies", type: "join", label: "Replies", collection: "comments", on: "note" },
  );
  const comments = entry({ slug: "comments", labels: { singular: "Comment", plural: "Comments" }, fields: [{ name: "note", type: "relationship", relationTo: "notes" }] });
  draw(draft, { world: [stored, comments] });
  const add = await screen.findByRole("button", { name: "Add new Note" });
  expect((add as HTMLButtonElement).disabled).toBe(true);
  expect(document.getElementById(add.getAttribute("aria-describedby")!)?.textContent).toBe("Works on real posts");
  expect(screen.getByText("Lists the Comments that link here, once saved")).toBeTruthy();
  // The publish box is there, every control in it off.
  expect(screen.getByText("sample only")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Create" }).matches(":disabled")).toBe(true);
});

test("Upload new is disabled with Works on real posts", async () => {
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
  expect(document.getElementById(upload.getAttribute("aria-describedby")!)?.textContent).toBe("Works on real posts");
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
  const edit = await screen.findByRole("button", { name: "Edit field" });
  edit.focus();
  await fireEvent.click(edit);
  expect(onselect).toHaveBeenCalledWith(draft.schema.fields[0]);
  props.selected = draft.schema.fields[0];
  await vi.waitFor(() => expect(edit.closest(".selected")).toBeTruthy());
});
