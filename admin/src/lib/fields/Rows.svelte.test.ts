// @vitest-environment jsdom
import { cleanup, fireEvent, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { SvelteSet } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);
beforeEach(() => {
  session.schemas = [
    {
      id: "b",
      schemaVersion: 1,
      builtin: false,
      dataOnly: [],
      schema: {
        slug: "callout",
        kind: "block",
        labels: { singular: "Callout" },
        fields: [
          { name: "tone", type: "select", options: ["info", "warning"] },
          { name: "code", type: "text", admin: { condition: { field: "tone", equals: "warning" } } },
        ],
      },
    },
  ];
});

const fields = [{ name: "label", type: "text", default: "New" }];
const rows = () => [{ label: "a" }, { label: "b" }, { label: "c" }];
const inputs = () => screen.getAllByLabelText("Label") as HTMLInputElement[];
const button = (name: string | RegExp) => screen.getByRole("button", { name });

test("move, duplicate, remove keep identity", async () => {
  const r = renderField("array", { fields }, rows());
  const [, b] = inputs();
  await fireEvent.click(button("Move Row 2 up"));
  expect(r.emitted()).toEqual([{ label: "b" }, { label: "a" }, { label: "c" }]);
  // The editor moved with its row rather than staying in place with a new value.
  expect(inputs()[0]).toBe(b);
  // At the top its Move up is disabled, so focus goes to Move down on the same row.
  expect(document.activeElement).toBe(button("Move Row 1 down"));
  expect(screen.getByRole("status").textContent).toBe("Row 2 moved to position 1 of 3");

  await fireEvent.click(button("Duplicate Row 1"));
  expect(r.emitted()).toEqual([{ label: "b" }, { label: "b" }, { label: "a" }, { label: "c" }]);
  expect(inputs()[0]).toBe(b);
  await fireEvent.input(inputs()[1], { target: { value: "copy" } });
  expect(r.emitted()[0]).toEqual({ label: "b" });

  const c = inputs()[3];
  await fireEvent.click(button("Remove Row 3"));
  expect(r.emitted()).toEqual([{ label: "b" }, { label: "copy" }, { label: "c" }]);
  expect(inputs()[2]).toBe(c);
  // Focus goes to the row that took its place.
  expect(document.activeElement).toBe(screen.getAllByRole("button", { expanded: true })[2]);
});

test("a new row takes its defaults and is focused", async () => {
  const r = renderField("array", { fields }, []);
  await fireEvent.click(button("Add row"));
  await tick();
  expect(r.emitted()).toEqual([{ label: "New" }]);
  expect(document.activeElement).toBe(inputs()[0]);
});

test("maxRows disables add, minRows disables remove", async () => {
  renderField("array", { fields, minRows: 2, maxRows: 3 }, rows());
  expect((button("Add row") as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByText("(at most 3)")).toBeTruthy();
  expect((button("Duplicate Row 1") as HTMLButtonElement).disabled).toBe(true);
  await fireEvent.click(button("Remove Row 1"));
  expect((button("Add row") as HTMLButtonElement).disabled).toBe(false);
  expect(screen.queryByText("(at most 3)")).toBeNull();
  expect((button("Remove Row 1") as HTMLButtonElement).disabled).toBe(true);
});

test("rows collapse, and the form opens one holding an error", async () => {
  const open = new SvelteSet<unknown>();
  renderField("array", { fields }, [...rows(), { label: "d" }], { context: { open, errorPaths: () => ["f.1.label"] } });
  // Over three rows, all collapse or expand at once.
  await fireEvent.click(button("Collapse all"));
  const toggles = screen.getAllByRole("button", { expanded: false });
  expect(toggles).toHaveLength(4);
  // The row with an error says so in its name.
  expect(toggles[1].textContent).toContain("(has errors)");
  open.add("f.1");
  await tick();
  expect(toggles[1].getAttribute("aria-expanded")).toBe("true");
  expect(toggles[0].getAttribute("aria-expanded")).toBe("false");
  await fireEvent.click(button("Expand all"));
  expect(screen.queryAllByRole("button", { expanded: false })).toHaveLength(0);
});

test("read-only rows can't be added, moved or removed", () => {
  renderField("array", { fields }, rows(), { readOnly: true });
  expect(screen.queryByRole("button", { name: "Add row" })).toBeNull();
  expect(screen.queryByRole("button", { name: /^Move/ })).toBeNull();
  expect(inputs()[0].getAttribute("aria-readonly")).toBe("true");
});

test("a condition inside an array row reads that row", async () => {
  const kinds = [
    { name: "kind", type: "select", options: ["plain", "linked"] },
    { name: "href", type: "url", admin: { condition: { field: "items.kind", equals: "linked" } } },
  ];
  // In a group at the top, so the value is the document conditions read.
  renderField("group", { fields: [{ name: "items", type: "array", fields: kinds }] }, { items: [{ kind: "linked" }, { kind: "plain" }] }, { doc: true, path: "" });
  expect(screen.getAllByLabelText("Href")).toHaveLength(1);
  await fireEvent.click(button("Move Row 2 up"));
  // The condition followed its row to its new place.
  const cards = screen.getAllByRole("listitem");
  expect(within(cards[0]).queryByLabelText("Href")).toBeNull();
  expect(within(cards[1]).getByLabelText("Href")).toBeTruthy();
});

test("blocks: the menu adds a type, headers name it, a shared block's condition reads its row", async () => {
  const r = renderField(
    "group",
    {
      fields: [
        {
          name: "layout",
          type: "blocks",
          blocks: [{ blockRef: "callout" }, { slug: "cta", labels: { singular: "Call to action" }, fields: [{ name: "text", type: "text" }] }],
        },
      ],
    },
    { layout: [{ id: "x1", blockType: "cta", text: "Spring sale" }] },
    { doc: true, path: "" },
  );
  const layout = () => (r.emitted() as { layout: unknown[] }).layout;
  expect(button(/^Call to action: Spring sale/)).toBeTruthy();
  const add = button("Add block");
  await fireEvent.click(add);
  expect(add.getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(button("Callout"));
  await fireEvent.click(button("Callout"));
  expect(layout()).toEqual([{ id: "x1", blockType: "cta", text: "Spring sale" }, { blockType: "callout" }]);
  expect(screen.queryByLabelText("Code")).toBeNull();
  await fireEvent.change(screen.getByLabelText("Tone"), { target: { value: "warning" } });
  expect(screen.getByLabelText("Code")).toBeTruthy();

  await fireEvent.click(button("Duplicate Call to action: Spring sale (row 1)"));
  expect(layout()[1]).toEqual({ blockType: "cta", text: "Spring sale" });

  // Escape closes the menu and gives focus back.
  await fireEvent.click(add);
  await fireEvent.keyDown(document.activeElement!, { key: "Escape" });
  expect(add.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(add);
});

test("a move announces the row by the name it had", async () => {
  renderField("array", { fields }, rows());
  await fireEvent.click(button("Move Row 1 down"));
  expect(screen.getByRole("status").textContent).toBe("Row 1 moved to position 2 of 3");
});

test("a row the form asked to open stays the one opened after a move", async () => {
  const open = new SvelteSet<unknown>(["f.1"]);
  renderField("array", { fields }, rows(), { context: { open } });
  await fireEvent.click(button("Row 1"));
  expect(button("Row 1").getAttribute("aria-expanded")).toBe("false");
  // The closed row moves into the place the form asked to open; it stays closed.
  await fireEvent.click(button("Move Row 1 down"));
  await tick();
  expect(button("Row 2").getAttribute("aria-expanded")).toBe("false");
});

test("a row added from outside doesn't take a removed row's closed state", async () => {
  const r = renderField("array", { fields }, rows());
  await fireEvent.click(button("Row 3"));
  r.set([{ label: "a" }, { label: "b" }]);
  await tick();
  r.set(rows());
  await tick();
  expect(button("Row 3").getAttribute("aria-expanded")).toBe("true");
});

test("at minRows, Remove says why it's disabled", () => {
  renderField("array", { fields, minRows: 3 }, rows());
  const note = screen.getByText("(minimum 3 rows)");
  expect(button("Remove Row 1").getAttribute("aria-describedby")).toBe(note.id);
});

test("nested lists: conditions and shared blocks read their own row at every depth", async () => {
  const links = {
    name: "links",
    type: "array",
    fields: [
      { name: "kind", type: "select", options: ["plain", "linked"] },
      { name: "href", type: "url", admin: { condition: { field: "items.layout.links.kind", equals: "linked" } } },
    ],
  };
  const items = {
    name: "items",
    type: "array",
    fields: [{ name: "layout", type: "blocks", blocks: [{ slug: "sec", fields: [links] }, { blockRef: "callout" }] }],
  };
  const doc = {
    items: [{ layout: [{ blockType: "callout", tone: "info" }, { blockType: "sec", links: [{ kind: "plain" }, { kind: "linked" }] }] }],
  };
  renderField("group", { fields: [items] }, doc, { doc: true, path: "" });
  // Only the second link of the second block shows its Href.
  expect(screen.getAllByLabelText("Href")).toHaveLength(1);
  expect(screen.getByLabelText("Href").closest("[data-path]")?.getAttribute("data-path")).toBe("items.0.layout.1.links.1.href");
  // The shared block inside the array: its condition, prefixed where it's placed, reads its row.
  expect(screen.queryByLabelText("Code")).toBeNull();
  await fireEvent.change(screen.getByLabelText("Tone"), { target: { value: "warning" } });
  expect(screen.getByLabelText("Code")).toBeTruthy();
});

test("a cancelled press in the Add block menu doesn't stop Tab from closing it", async () => {
  vi.useFakeTimers();
  try {
    renderField("blocks", { blocks: [{ slug: "cta", fields: [] }, { slug: "hero", fields: [] }] }, []);
    const add = button("Add block");
    await fireEvent.click(add);
    const option = button("Cta");
    // A touch scroll inside the menu: the press starts, then the browser cancels it.
    await fireEvent.pointerDown(option);
    await fireEvent.pointerCancel(window);
    vi.runAllTimers();
    // Focus leaves the menu for something outside it.
    const outside = document.body.appendChild(document.createElement("button"));
    outside.focus();
    await fireEvent.focusOut(option, { relatedTarget: outside });
    vi.runAllTimers();
    await tick();
    expect(add.getAttribute("aria-expanded")).toBe("false");
    outside.remove();
  } finally {
    vi.useRealTimers();
  }
});

test("blocks: a type the field mustn't gain isn't offered, and with none left nothing is", async () => {
  const state = (blocks: string[]) => () => ({ readOnly: false, errors: [], access: { create: true, update: true }, locked: { blocks, uploads: [] } });
  const types = { blocks: [{ slug: "cta", fields: [] }, { slug: "hero", fields: [] }] };
  const r = renderField("blocks", types, [], { fieldState: state(["hero"]) });
  await fireEvent.click(button("Add block"));
  expect(button("Cta")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Hero" })).toBeNull();
  r.unmount();
  renderField("blocks", types, [], { fieldState: state(["cta", "hero"]) });
  expect(button("Add block").hasAttribute("disabled")).toBe(true);
});
