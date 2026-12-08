// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import AddField from "./AddField.svelte";

beforeEach(() => {
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
});
afterEach(cleanup);

const entry = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });
const authors: Schema = { slug: "authors", fields: [{ name: "name", type: "text", label: "Name" }, { name: "bio", type: "textarea" }] };
const posts: Schema = {
  slug: "posts",
  fields: [
    { name: "title", type: "text", label: "Title" },
    { name: "author", type: "relationship", relationTo: "authors" },
  ],
};
const comments: Schema = { slug: "comments", fields: [{ name: "post", type: "relationship", relationTo: "posts" }] };
const cta: Schema = { slug: "cta", kind: "block", labels: { singular: "Call to action", plural: "Calls to action" }, fields: [] };
const world = [entry(posts), entry(authors), entry(comments), entry(cta)];
const top = { top: true, inList: false, global: false };

function open(props: Partial<{ taken: string[]; place: typeof top; world: SchemaEntry[] }> = {}) {
  const onadd = vi.fn<(f: Field) => void>();
  const onclose = vi.fn();
  render(AddField, { props: { place: top, world, taken: ["title", "author", "id"], to: "Posts", schema: posts, list: posts.fields, onadd, onclose, ...props } });
  return { onadd, onclose };
}
const pick = (name: string | RegExp) => fireEvent.click(screen.getByRole("radio", { name }));
const label = (text: string) => fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: text } });
const add = () => fireEvent.click(screen.getByRole("button", { name: "Add field" }));

test("the picker is a grouped radio group with descriptions", () => {
  open();
  expect(screen.getByRole("dialog", { name: "Add a field to Posts" })).toBeTruthy();
  const groups = screen.getAllByRole("group");
  expect(groups.map((g) => g.querySelector("legend")?.textContent)).toEqual(["Basic", "Choices", "Content", "Layout", "Advanced"]);
  const radios = screen.getAllByRole("radio");
  expect(radios).toHaveLength(24);
  for (const r of radios) {
    const by = r.getAttribute("aria-describedby");
    expect(by).toBeTruthy();
    expect(document.getElementById(by!)?.textContent?.trim()).toBeTruthy();
  }
  expect(within(groups[0]).getByRole("radio", { name: "Text" })).toHaveProperty("checked", true);
  // One group of radios, so arrow keys move through every type.
  expect(new Set(radios.map((r) => r.getAttribute("name"))).size).toBe(1);
});

test("a type the place can't take is left out, and upload says why it's off", () => {
  open({ place: { top: false, inList: true, global: false } });
  expect(screen.queryByRole("radio", { name: /^Slug/ })).toBeNull();
  expect(screen.queryByRole("radio", { name: /^Items that link here/ })).toBeNull();
  const upload = screen.getByRole("radio", { name: "Image or file" }) as HTMLInputElement;
  expect(upload.disabled).toBe(true);
  expect(document.getElementById(upload.getAttribute("aria-describedby")!)?.textContent).toBe("No content type holds files yet. Create one with Files on.");
});

test("Add field writes the type's short form and focuses the new row's Label", async () => {
  // The name follows the label and stays clear of what's taken.
  const first = open();
  let { onadd } = first;
  await label("Price (USD)");
  expect(screen.getByText("priceUsd")).toBeTruthy();
  await fireEvent.click(screen.getByRole("checkbox", { name: "Required" }));
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "priceUsd", type: "text", label: "Price (USD)", required: true });
  // The caller closes it and moves focus to the new row's Label; Cancel only closes.
  expect(first.onclose).not.toHaveBeenCalled();
  cleanup();

  ({ onadd } = open());
  await label("Title");
  expect(screen.getByText("title2")).toBeTruthy();
  await pick("Yes / No");
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "title2", type: "boolean", label: "Title" });
  cleanup();

  // A label is needed: nothing is added, and the error is on the field.
  ({ onadd } = open());
  await add();
  expect(onadd).not.toHaveBeenCalled();
  const input = screen.getByRole("textbox", { name: "Label" });
  expect(input.getAttribute("aria-invalid")).toBe("true");
  expect(document.getElementById(input.getAttribute("aria-describedby")!)?.textContent).toBe("Label is required");
  expect(document.activeElement).toBe(input);
  // Fixing it clears the error straight away.
  await label("Teaser");
  expect(input.getAttribute("aria-invalid")).toBeNull();
  expect(screen.queryByText("Label is required")).toBeNull();
  cleanup();

  // Choices, one per line.
  ({ onadd } = open());
  await pick("Dropdown");
  await label("Size");
  await add();
  expect(onadd).not.toHaveBeenCalled();
  await fireEvent.input(screen.getByRole("textbox", { name: "Choices" }), { target: { value: "Small\n\n Large \nSmall" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "size", type: "select", label: "Size", options: ["Small", "Large"] });
  cleanup();

  // Link to other content: which content types (collections only).
  ({ onadd } = open());
  await pick("Link to other content");
  await label("Related");
  expect(screen.queryByRole("checkbox", { name: "Call to action" })).toBeNull();
  await fireEvent.click(screen.getByRole("checkbox", { name: "Authors" }));
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "related", type: "relationship", label: "Related", relationTo: "authors" });
  cleanup();

  // Slug: made from a top-level text field.
  ({ onadd } = open());
  await pick(/^Slug/);
  await label("Slug");
  expect((screen.getByRole("combobox", { name: "Made from" }) as HTMLSelectElement).value).toBe("title");
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "slug", type: "slug", label: "Slug", from: "title" });
  cleanup();

  // Tabs: no name, no Required; the label is the first tab's.
  ({ onadd } = open());
  await pick("Tabs");
  expect(screen.queryByRole("checkbox", { name: "Required" })).toBeNull();
  expect(screen.queryByText(/Name in the API/)).toBeNull();
  await fireEvent.input(screen.getByRole("textbox", { name: "First tab's label" }), { target: { value: "Content" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({ type: "tabs", tabs: [{ label: "Content", fields: [] }] });
  cleanup();

  // Collapsible section: its title is the label.
  ({ onadd } = open());
  await pick("Collapsible section");
  await fireEvent.input(screen.getByRole("textbox", { name: "Title" }), { target: { value: "SEO" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({ type: "collapsible", label: "SEO", fields: [] });
  cleanup();

  // Side by side: nothing to ask.
  ({ onadd } = open());
  await pick(/^Side by side/);
  await add();
  expect(onadd).toHaveBeenCalledWith({ type: "row", fields: [] });
  cleanup();

  // Flexible content: a new block type, or a shared one.
  ({ onadd } = open());
  await pick(/^Flexible content/);
  await label("Layout");
  await fireEvent.input(screen.getByRole("textbox", { name: "Block type label" }), { target: { value: "Hero banner" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({
    name: "layout",
    type: "blocks",
    label: "Layout",
    blocks: [{ slug: "hero_banner", labels: { singular: "Hero banner", plural: "Hero banner" }, fields: [] }],
  });
  cleanup();
  ({ onadd } = open());
  await pick(/^Flexible content/);
  await label("Layout");
  await fireEvent.click(screen.getByRole("radio", { name: "Use a shared block" }));
  await fireEvent.change(screen.getByRole("combobox", { name: "Shared block" }), { target: { value: "cta" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "layout", type: "blocks", label: "Layout", blocks: [{ blockRef: "cta" }] });
  cleanup();

  // Items that link here: a collection with a link field pointing here.
  ({ onadd } = open());
  await pick(/^Items that link here/);
  expect(screen.queryByRole("checkbox", { name: "Required" })).toBeNull();
  await label("Comments");
  const collection = screen.getByRole("combobox", { name: "Content type" }) as HTMLSelectElement;
  expect([...collection.options].map((o) => o.value)).toEqual(["comments"]);
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "comments", type: "join", label: "Comments", collection: "comments", on: "post" });
  cleanup();

  // Value from linked content: the link here and the field there; the type follows it.
  ({ onadd } = open());
  await pick(/^Value from linked content/);
  await label("Author bio");
  expect((screen.getByRole("combobox", { name: "Link field" }) as HTMLSelectElement).value).toBe("author");
  await fireEvent.change(screen.getByRole("combobox", { name: "Field there" }), { target: { value: "bio" } });
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "authorBio", type: "textarea", label: "Author bio", virtual: "author.bio" });
});

test("Change edits the name, and a bad or taken one is refused", async () => {
  const { onadd, onclose } = open();
  await label("Price");
  await fireEvent.click(screen.getByRole("button", { name: "Change" }));
  const name = screen.getByRole("textbox", { name: "Name in the API" });
  await fireEvent.input(name, { target: { value: "title" } });
  await add();
  expect(onadd).not.toHaveBeenCalled();
  expect(document.getElementById(name.getAttribute("aria-describedby")!)?.textContent).toBe("Give this field a name no other field beside it has");
  await fireEvent.input(name, { target: { value: "id" } });
  await add();
  expect(document.getElementById(name.getAttribute("aria-describedby")!)?.textContent).toBe("Pick another name: the server uses this one here");
  await fireEvent.input(name, { target: { value: "9lives" } });
  await add();
  expect(document.getElementById(name.getAttribute("aria-describedby")!)?.textContent).toMatch(/^Start the name with a letter/);
  await fireEvent.input(name, { target: { value: "cost" } });
  // A label edit after Change leaves the chosen name alone.
  await label("Price again");
  await add();
  expect(onadd).toHaveBeenCalledWith({ name: "cost", type: "text", label: "Price again" });
  await fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(onclose).toHaveBeenCalled();
});
