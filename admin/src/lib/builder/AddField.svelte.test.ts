// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import AddField from "./AddField.svelte";
import { checkSchema } from "./checks.ts";
import fixture from "./fixtures/add-field.json";
import { TYPES } from "./types.ts";

beforeEach(() => {
  // jsdom has no modal dialogs, and doesn't scroll.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(cleanup);

const entry = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });
const others = fixture.others as Schema[];
// Posts as it stands before anything is added: a title and an author link.
const posts: Schema = { slug: "posts", fields: (fixture.schema.fields as Field[]).slice(0, 2) };
const world = [entry(posts), ...others.map(entry)];
const top = { top: true, inList: false, global: false };

function open(props: Partial<{ taken: string[]; place: typeof top; world: SchemaEntry[]; schema: Schema; locked: boolean }> = {}) {
  const onadd = vi.fn<(f: Field) => void>();
  const onclose = vi.fn();
  const schema = props.schema ?? posts;
  render(AddField, { props: { place: top, world, taken: ["title", "author"], to: "Posts", schema, list: schema.fields, onadd, onclose, ...props } });
  return { onadd, onclose };
}
const pick = (name: string | RegExp) => fireEvent.click(screen.getByRole("radio", { name }));
const fill = (name: string, value: string) => fireEvent.input(screen.getByRole("textbox", { name }), { target: { value } });
const label = (text: string) => fill("Label", text);
/** Types each choice's label, adding a row for each after the first. */
async function choices(...labels: string[]) {
  for (const [i, l] of labels.entries()) {
    if (i) await fireEvent.click(screen.getByRole("button", { name: "Add row" }));
    await fireEvent.input(screen.getByRole("textbox", { name: `Label Row ${i + 1}` }), { target: { value: l } });
  }
}
const add = () => fireEvent.click(screen.getByRole("button", { name: "Add field" }));
const described = (el: Element) => (el.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent?.trim());

test("the picker is a grouped radio group with descriptions", () => {
  open();
  expect(screen.getByRole("dialog", { name: "Add a field to Posts" })).toBeTruthy();
  const groups = screen.getAllByRole("group");
  expect(groups.map((g) => g.querySelector("legend")?.textContent)).toEqual(["Basic", "Choices", "Content", "Layout", "Advanced"]);
  const radios = screen.getAllByRole("radio");
  expect(radios).toHaveLength(24);
  for (const r of radios) expect(described(r)[0]).toBeTruthy();
  expect(within(groups[0]).getByRole("radio", { name: "Text" })).toHaveProperty("checked", true);
  // One group of radios, so arrow keys move through every type.
  expect(new Set(radios.map((r) => r.getAttribute("name"))).size).toBe(1);
});

test("a type the place can't take is left out, and upload says why it's off", () => {
  open({ place: { top: false, inList: true, global: false } });
  expect(screen.queryByRole("radio", { name: /^Slug/ })).toBeNull();
  expect(screen.queryByRole("radio", { name: /^Items that link here/ })).toBeNull();
  cleanup();
  open({ world: [entry(posts), ...others.filter((s) => s.slug !== "media").map(entry)] });
  const upload = screen.getByRole("radio", { name: "Image or file" }) as HTMLInputElement;
  expect(upload.disabled).toBe(true);
  expect(described(upload)).toEqual(["No content type holds files yet. Create one with Files on."]);
});

test("join and virtual are off, with the reason, when there's nothing to pick", async () => {
  const lone: Schema = { slug: "notes", fields: [{ name: "title", type: "text" }] };
  open({ schema: lone, world: [entry(lone), ...others.map(entry)] });
  const join = screen.getByRole("radio", { name: /^Items that link here/ }) as HTMLInputElement;
  expect(join.disabled).toBe(true);
  expect(described(join)).toEqual(["Nothing links here yet. Add a Link to other content field that points here first."]);
  const virtual = screen.getByRole("radio", { name: /^Value from linked content/ }) as HTMLInputElement;
  expect(virtual.disabled).toBe(true);
  expect(described(virtual)).toEqual(["Add a Link to other content field here first."]);
  cleanup();

  // A link to something with nothing to show: the form says so, and nothing is added.
  const bare: Schema = { slug: "tags", fields: [{ name: "items", type: "array", fields: [] }] };
  const linked: Schema = { slug: "notes", fields: [{ name: "tag", type: "relationship", relationTo: "tags" }] };
  const { onadd } = open({ schema: linked, world: [entry(linked), entry(bare)] });
  await pick(/^Value from linked content/);
  expect(screen.getByText("There's nothing in Tags this can show.")).toBeTruthy();
  expect(screen.queryByRole("combobox", { name: "Field to show" })).toBeNull();
  await label("Tag name");
  await add();
  expect(onadd).not.toHaveBeenCalled();
});

// Each type, filled in as a person would; what's written is the fixture's field, which the
// server takes (admin_fixtures.rs) and the client checks pass.
const FILL: Record<string, () => Promise<unknown>> = {
  text: () => label("Subtitle"),
  textarea: () => label("Summary"),
  number: () => label("Price"),
  boolean: () => label("Featured"),
  date: () => label("Published on"),
  email: () => label("Contact email"),
  url: () => label("Website"),
  slug: async () => {
    await label("Slug");
    expect((screen.getByRole("combobox", { name: "Made from" }) as HTMLSelectElement).value).toBe("title");
  },
  select: async () => {
    await label("Size");
    await choices("Small", "Large");
  },
  radio: async () => {
    await label("Colour");
    await choices("Red", "Blue");
  },
  richText: () => label("Body"),
  // The only collection holding files is ticked already.
  upload: () => label("Cover"),
  relationship: async () => {
    await label("Related");
    expect(screen.queryByRole("checkbox", { name: "Call to action" })).toBeNull();
    await fireEvent.click(screen.getByRole("checkbox", { name: "Authors" }));
  },
  group: () => label("Meta"),
  array: () => label("Gallery"),
  blocks: async () => {
    await label("Layout");
    await fill("Block type label", "Hero banner");
  },
  row: async () => {
    expect(screen.queryByRole("textbox", { name: "Label" })).toBeNull();
  },
  collapsible: () => fill("Title", "SEO"),
  tabs: async () => {
    expect(screen.queryByRole("checkbox", { name: "Required" })).toBeNull();
    expect(screen.queryByText(/Name in the API/)).toBeNull();
    await fill("First tab", "Content");
  },
  code: () => label("Snippet"),
  json: () => label("Data"),
  point: () => label("Location"),
  join: async () => {
    expect(screen.queryByRole("checkbox", { name: "Required" })).toBeNull();
    await label("Comments");
    expect([...(screen.getByRole("combobox", { name: "Content type" }) as HTMLSelectElement).options].map((o) => o.value)).toEqual(["comments"]);
  },
  virtual: async () => {
    await label("Author bio");
    expect((screen.getByRole("combobox", { name: "Link field here" }) as HTMLSelectElement).value).toBe("author");
    await fireEvent.change(screen.getByRole("combobox", { name: "Field to show" }), { target: { value: "bio" } });
  },
};

test("Add field writes each type as the fixture has it, and together they pass the checks", async () => {
  const written: Field[] = [];
  for (const [i, choice] of TYPES.entries()) {
    const { onadd, onclose } = open();
    await fireEvent.click(document.querySelector(`input[type="radio"][value="${choice.id}"]`)!);
    await FILL[choice.id]();
    await add();
    expect(onadd, choice.id).toHaveBeenCalledOnce();
    expect(onadd.mock.calls[0][0], choice.id).toEqual(fixture.schema.fields[i + 2]);
    // The caller closes the dialog; Add field doesn't.
    expect(onclose).not.toHaveBeenCalled();
    written.push(onadd.mock.calls[0][0]);
    cleanup();
  }
  // Flexible content can start from a shared block too.
  const { onadd } = open();
  await pick(/^Flexible content/);
  await label("Sections");
  await fireEvent.click(screen.getByRole("radio", { name: "Use a shared block" }));
  await fireEvent.change(screen.getByRole("combobox", { name: "Shared block" }), { target: { value: "cta" } });
  await add();
  expect(onadd.mock.calls[0][0]).toEqual(fixture.schema.fields[2 + TYPES.length]);
  written.push(onadd.mock.calls[0][0]);
  cleanup();
  const schema = { ...posts, fields: [...posts.fields, ...written] };
  expect(schema).toEqual(fixture.schema);
  expect(checkSchema(schema, world)).toEqual([]);
});

test("Required is written when ticked", async () => {
  const { onadd } = open();
  await label("Price (USD)");
  expect(screen.getByText("priceUsd")).toBeTruthy();
  await fireEvent.click(screen.getByRole("checkbox", { name: "Required" }));
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "priceUsd", type: "text", label: "Price (USD)", required: true });
});

test("the name is made clear of siblings and of what the level keeps", async () => {
  let { onadd } = open();
  await label("Title");
  expect(screen.getByText("title2")).toBeTruthy();
  await label("ID");
  expect(screen.getByText("id2")).toBeTruthy();
  await label("Crème brûlée");
  expect(screen.getByText("cremeBrulee")).toBeTruthy();
  await pick(/^Flexible content/);
  await fill("Block type label", "Crème");
  await add();
  expect(onadd.mock.calls[0][0].blocks).toEqual([{ slug: "creme", labels: { singular: "Crème", plural: "Crème" }, fields: [] }]);
  cleanup();

  ({ onadd } = open());
  await label("Layout");
  await pick(/^Flexible content/);
  await fireEvent.click(screen.getByRole("radio", { name: "Use a shared block" }));
  await fireEvent.change(screen.getByRole("combobox", { name: "Shared block" }), { target: { value: "cta" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "layout", type: "blocks", label: "Layout", blocks: [{ blockRef: "cta" }] });
});

test("a target ticked for one type isn't written for another that can't take it", async () => {
  const { onadd } = open();
  await pick("Link to other content");
  await label("Picture");
  await fireEvent.click(screen.getByRole("checkbox", { name: "Authors" }));
  await pick("Image or file");
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "picture", type: "upload", label: "Picture", relationTo: "media" });
});

test("errors sit on the controls, focus the first, and go once fixed", async () => {
  const { onadd } = open();
  await add();
  expect(onadd).not.toHaveBeenCalled();
  const input = screen.getByRole("textbox", { name: "Label" });
  expect(input.getAttribute("aria-invalid")).toBe("true");
  expect(described(input)).toEqual(["Label is required"]);
  expect(document.activeElement).toBe(input);
  await label("Teaser");
  expect(input.getAttribute("aria-invalid")).toBeNull();
  expect(screen.queryByText("Label is required")).toBeNull();

  // No target ticked: each checkbox carries the error.
  await pick("Link to other content");
  await add();
  const boxes = screen.getAllByRole("checkbox").filter((c) => c.closest("fieldset.plain"));
  expect(boxes.length).toBeGreaterThan(1);
  for (const box of boxes) {
    expect(box.getAttribute("aria-invalid")).toBe("true");
    expect(described(box)).toEqual(["Pick at least one content type to link to"]);
  }
  expect(document.activeElement).toBe(boxes[0]);
  expect(onadd).not.toHaveBeenCalled();
});

test("Change edits the name, and a bad or taken one is refused", async () => {
  const { onadd, onclose } = open();
  await label("Price");
  await fireEvent.click(screen.getByRole("button", { name: "Change" }));
  const name = screen.getByRole("textbox", { name: "Name in the API" });
  await fireEvent.input(name, { target: { value: "title" } });
  await add();
  expect(onadd).not.toHaveBeenCalled();
  expect(described(name)).toEqual(["Give this field a name no other field beside it has"]);
  await fireEvent.input(name, { target: { value: "id" } });
  expect(described(name)).toEqual(["Pick another name: the server uses this one here"]);
  await fireEvent.input(name, { target: { value: "9lives" } });
  expect(described(name)[0]).toMatch(/^Start the name with a letter/);
  await fireEvent.input(name, { target: { value: "cost" } });
  // A label edit after Change leaves the chosen name alone.
  await label("Price again");
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "cost", type: "text", label: "Price again" });
  await fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(onclose).toHaveBeenCalled();
});

test("picking a type with the pointer brings its form into view", async () => {
  open();
  const scroll = vi.mocked(Element.prototype.scrollIntoView);
  // Safari gives a click on a radio `detail` 0, so the pointer is known from pointerdown.
  const dropdown = screen.getByRole("radio", { name: "Dropdown" });
  await fireEvent.pointerDown(dropdown.closest(".type")!);
  await fireEvent.click(dropdown, { detail: 0 });
  expect(scroll).toHaveBeenCalledOnce();
  expect(scroll.mock.contexts[0]).toBe(screen.getByRole("textbox", { name: "Label" }).closest(".details"));
  // Arrow keys move through the types without the dialog jumping away from them.
  await fireEvent.click(screen.getByRole("radio", { name: "Radio buttons" }), { detail: 0 });
  expect(scroll).toHaveBeenCalledOnce();
});

test("choices typed with the same value are refused, with the reason", async () => {
  const { onadd } = open();
  await pick("Dropdown");
  await label("Size");
  await choices("Small", "Big");
  await fireEvent.input(screen.getByRole("textbox", { name: "Stored value Row 2" }), { target: { value: "small" } });
  await add();
  expect(onadd).not.toHaveBeenCalled();
  expect(screen.getByText("Add at least one choice, and give each choice a value of its own")).toBeTruthy();
});

test("a virtual reading code takes its language", async () => {
  const snippets: Schema = { slug: "snippets", fields: [{ name: "body", type: "code", language: "rust" }] };
  const notes: Schema = { slug: "notes", fields: [{ name: "snippet", type: "relationship", relationTo: "snippets" }] };
  const { onadd } = open({ schema: notes, world: [entry(notes), entry(snippets)] });
  await pick(/^Value from linked content/);
  await label("Code");
  await add();
  expect(onadd.mock.calls[0][0]).toEqual({ name: "code", type: "code", label: "Code", language: "rust", virtual: "snippet.body" });
});

test("a change that starts running while it's open refuses the add, and says why", async () => {
  const { onadd } = open({ locked: true });
  await label("Rating");
  const button = screen.getByRole("button", { name: "Add field" });
  button.focus();
  await add();
  expect(onadd).not.toHaveBeenCalled();
  const why = screen.getByRole("alert");
  expect(why.textContent).toBe("A change to this content type is running, so no field can be added until it's done. Cancel to go back.");
  expect(described(button)).toEqual([why.textContent]);
  // Focus stays where it was, with Cancel one Tab away.
  expect(document.activeElement).toBe(button);
});
