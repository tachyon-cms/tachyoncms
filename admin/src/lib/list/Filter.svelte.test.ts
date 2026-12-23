// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { LinkCache } from "#lib/form/values.ts";
import { type Access, type SchemaEntry, session } from "#lib/session.svelte.ts";
import Filter from "./Filter.svelte";
import { filterableFields, type Row } from "./filters.ts";

const T1 = "0193a5b2-7c1d-7000-8000-000000000001";
const T2 = "0193a5b2-7c1d-7000-8000-000000000002";

const notes = {
  slug: "notes",
  fields: [
    { name: "title", type: "text" },
    { name: "views", type: "number" },
    { name: "featured", type: "boolean" },
    { name: "day", type: "date", dateOnly: true },
    { name: "kind", type: "select", options: ["news", "howto"] },
    { name: "topic", type: "relationship", relationTo: "topics" },
  ],
};
const fields = filterableFields(notes, () => true);
const entry = (schema: SchemaEntry["schema"]): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });
const reader = { read: true, fields: { name: { read: true } } };

let urls: string[] = [];
beforeEach(() => {
  urls = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      urls.push(decodeURIComponent(url));
      return new Response(JSON.stringify({ docs: [{ id: T1, name: "News" }, { id: T2, name: "Sport" }] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }),
  );
  Object.assign(session, {
    access: { collections: { topics: reader, notes: reader }, globals: {}, schemas: true, users: false } as unknown as Access,
    schemas: [entry({ slug: "topics", fields: [{ name: "name", type: "text" }], admin: { useAsTitle: "name" } }), entry(notes)],
  });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function show(rows: Row[], links: LinkCache = new SvelteMap()) {
  const onapply = vi.fn(async () => {});
  render(Filter, { props: { fields, rows, links, schemas: session.schemas, onapply } });
  return onapply;
}

test("chips remove one filter", async () => {
  const links: LinkCache = new SvelteMap([[`topics:${T1}`, { title: "News" }]]);
  const onapply = show(
    [
      { field: "topic", op: "equals", value: T1 },
      { field: "views", op: "gt", value: 3 },
    ],
    links,
  );
  await fireEvent.click(screen.getByRole("button", { name: "Remove filter: Topic is News" }));
  expect(onapply).toHaveBeenCalledWith([{ field: "views", op: "gt", value: 3 }]);
  await fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
  expect(onapply).toHaveBeenLastCalledWith([]);
  // Two on one field: only the one clicked goes.
  cleanup();
  const again = show([
    { field: "views", op: "gt", value: 3 },
    { field: "views", op: "lt", value: 10 },
  ]);
  await fireEvent.click(screen.getByRole("button", { name: "Remove filter: Views is less than 10" }));
  expect(again).toHaveBeenCalledWith([{ field: "views", op: "gt", value: 3 }]);
  await fireEvent.click(screen.getByRole("button", { name: "Remove filter: Views is more than 3" }));
  expect(again).toHaveBeenLastCalledWith([{ field: "views", op: "lt", value: 10 }]);
});

test("chips name a link from the address once its title is read", async () => {
  show([{ field: "topic", op: "in", value: [T1, T2] }]);
  expect(await screen.findByRole("button", { name: "Remove filter: Topic is one of News, Sport" })).toBeTruthy();
  expect(urls.some((u) => u.includes(`/api/topics?`) && u.includes(`where[id][in]=${T1},${T2}`))).toBe(true);
});

test("the builder: a fieldset per row, named controls, add and remove", async () => {
  const onapply = show([{ field: "views", op: "gt", value: 3 }]);
  const toggle = screen.getByRole("button", { name: "Filter" });
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  await fireEvent.click(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  const first = screen.getByRole("group", { name: "Filter 1" });
  expect((within(first).getByLabelText("Field") as HTMLSelectElement).value).toBe("views");
  expect((within(first).getByLabelText("Condition") as HTMLSelectElement).value).toBe("gt");
  expect((within(first).getByLabelText("Value") as HTMLInputElement).value).toBe("3");

  await fireEvent.click(screen.getByRole("button", { name: "Add filter" }));
  const second = screen.getByRole("group", { name: "Filter 2" });
  expect(document.activeElement).toBe(within(second).getByLabelText("Field"));
  await fireEvent.click(within(second).getByRole("button", { name: "Remove filter 2" }));
  expect(screen.queryByRole("group", { name: "Filter 2" })).toBeNull();

  await fireEvent.submit(screen.getByRole("button", { name: "Apply filters" }).closest("form")!);
  expect(onapply).toHaveBeenCalledWith([{ field: "views", op: "gt", value: 3 }]);
});

test("a row without a value isn't applied, and says so", async () => {
  const onapply = show([]);
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  // Opened with nothing applied, it starts with one row.
  const row = screen.getByRole("group", { name: "Filter 1" });
  await fireEvent.submit(row.closest("form")!);
  expect(onapply).not.toHaveBeenCalled();
  expect(within(row).getByText("Value is needed.")).toBeTruthy();
  expect(document.activeElement).toBe(within(row).getByLabelText("Value"));
});

test("each kind's value editor", async () => {
  const onapply = show([]);
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  const row = screen.getByRole("group", { name: "Filter 1" });
  const field = within(row).getByLabelText("Field");
  const condition = () => within(row).getByLabelText("Condition") as HTMLSelectElement;
  const value = () => within(row).getByLabelText("Value") as HTMLInputElement | HTMLSelectElement;

  await fireEvent.change(field, { target: { value: "title" } });
  expect([...condition().options].map((o) => o.text)).toEqual(["is", "is not", "contains", "is set", "is not set"]);
  expect(value().getAttribute("type")).toBe("text");

  await fireEvent.change(field, { target: { value: "featured" } });
  expect([...(value() as HTMLSelectElement).options].map((o) => o.text)).toEqual(["None", "Yes", "No"]);
  await fireEvent.change(value(), { target: { value: "false" } });

  await fireEvent.change(field, { target: { value: "day" } });
  expect(value().getAttribute("type")).toBe("date");

  await fireEvent.change(field, { target: { value: "updatedAt" } });
  expect([...condition().options].map((o) => o.text)).toEqual(["is before", "is after"]);
  expect(within(row).getByRole("group", { name: "Value" })).toBeTruthy();

  await fireEvent.change(field, { target: { value: "topic" } });
  expect(within(row).getByRole("combobox", { name: "Value" })).toBeTruthy();

  await fireEvent.change(field, { target: { value: "kind" } });
  await fireEvent.change(condition(), { target: { value: "in" } });
  const kinds = within(row).getByRole("group", { name: "Value" });
  await fireEvent.click(within(kinds).getByLabelText("news"));
  await fireEvent.click(within(kinds).getByLabelText("howto"));

  // Is set needs no value.
  await fireEvent.click(screen.getByRole("button", { name: "Add filter" }));
  const second = screen.getByRole("group", { name: "Filter 2" });
  await fireEvent.change(within(second).getByLabelText("Condition"), { target: { value: "unset" } });
  expect(within(second).queryByLabelText("Value")).toBeNull();

  await fireEvent.submit(row.closest("form")!);
  expect(onapply).toHaveBeenCalledWith([
    { field: "kind", op: "in", value: ["news", "howto"] },
    { field: "title", op: "unset" },
  ]);
});

test("is one of takes 100 picks across every filter, and says so", async () => {
  const ids = (n: number, from: number) => Array.from({ length: n }, (_, i) => `0193a5b2-7c1d-7000-8000-${String(from + i).padStart(12, "0")}`);
  const onapply = show([
    { field: "topic", op: "in", value: ids(60, 0) },
    { field: "topic", op: "in", value: ids(60, 100) },
  ]);
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  const second = screen.getByRole("group", { name: "Filter 2" });
  await fireEvent.submit(second.closest("form")!);
  expect(onapply).not.toHaveBeenCalled();
  expect(within(second).getByText("Value takes 100 picks at most across all filters.")).toBeTruthy();
  expect(within(screen.getByRole("group", { name: "Filter 1" })).queryByText(/100 picks/)).toBeNull();
  await waitFor(() => expect(document.activeElement).toBe(within(second).getByRole("combobox", { name: "Value" })));
});

test("an upload's size is typed in MB, shows the unit, and is applied in bytes", async () => {
  const media = filterableFields({ slug: "media", upload: {}, fields: [] }, () => true);
  const onapply = vi.fn(async () => {});
  render(Filter, { props: { fields: media, rows: [], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply } });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  const row = screen.getByRole("group", { name: "Filter 1" });
  const field = within(row).getByLabelText("Field") as HTMLSelectElement;
  expect([...field.options].map((o) => o.textContent)).toEqual(["Type", "Size", "Created", "Updated"]);
  expect((within(row).getByLabelText("Condition") as HTMLSelectElement).value).toBe("like");
  await fireEvent.change(field, { target: { value: "filesize" } });
  expect(row.querySelector(".unit")?.textContent).toBe("MB");
  await fireEvent.input(within(row).getByLabelText("Value in MB"), { target: { value: "2.5" } });
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(onapply).toHaveBeenCalledWith([{ field: "filesize", op: "lt", value: 2_500_000 }]);
});

test("images only is a pressed-or-not button on an upload collection alone", async () => {
  const media = filterableFields({ slug: "media", upload: {}, fields: [] }, () => true);
  const onapply = vi.fn(async () => {});
  const r = render(Filter, { props: { fields: media, rows: [], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply } });
  const button = screen.getByRole("button", { name: "Images only" });
  expect(button.getAttribute("aria-pressed")).toBe("false");
  await fireEvent.click(button);
  expect(onapply).toHaveBeenCalledWith([{ field: "mimeType", op: "like", value: "image/" }]);
  await r.rerender({ fields: media, rows: [{ field: "mimeType", op: "like", value: "image/" }], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply });
  expect(button.getAttribute("aria-pressed")).toBe("true");
  await fireEvent.click(button);
  expect(onapply).toHaveBeenLastCalledWith([]);
  cleanup();
  show([]);
  expect(screen.queryByRole("button", { name: "Images only" })).toBeNull();
});

test("images only pressed while the builder is open changes its rows too, so Apply keeps it", async () => {
  const media = filterableFields({ slug: "media", upload: {}, fields: [] }, () => true);
  const onapply = vi.fn(async () => {});
  const props = { fields: media, rows: [] as Row[], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply };
  const r = render(Filter, { props });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  const first = screen.getByRole("group", { name: "Filter 1" });
  await fireEvent.change(within(first).getByLabelText("Field"), { target: { value: "filesize" } });
  await fireEvent.input(within(first).getByLabelText("Value in MB"), { target: { value: "1.2345678" } });
  await fireEvent.click(screen.getByRole("button", { name: "Images only" }));
  expect(onapply).toHaveBeenLastCalledWith([{ field: "mimeType", op: "like", value: "image/" }]);
  await r.rerender({ ...props, rows: [{ field: "mimeType", op: "like", value: "image/" }] });
  // What's typed isn't rounded while typing.
  expect((within(first).getByLabelText("Value in MB") as HTMLInputElement).value).toBe("1.2345678");
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(onapply).toHaveBeenLastCalledWith([
    { field: "filesize", op: "lt", value: 1_234_568 },
    { field: "mimeType", op: "like", value: "image/" },
  ]);
  // And off again with the builder open: Apply doesn't bring it back.
  await r.rerender({ ...props, rows: [{ field: "filesize", op: "lt", value: 1_234_568 }, { field: "mimeType", op: "like", value: "image/" }] });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  expect((within(screen.getByRole("group", { name: "Filter 1" })).getByLabelText("Value in MB") as HTMLInputElement).value).toBe("1.234568");
  await fireEvent.click(screen.getByRole("button", { name: "Images only" }));
  expect(onapply).toHaveBeenLastCalledWith([{ field: "filesize", op: "lt", value: 1_234_568 }]);
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(onapply).toHaveBeenLastCalledWith([{ field: "filesize", op: "lt", value: 1_234_568 }]);
});

test("a size below 0, or less than 0 bytes, isn't applied", async () => {
  const media = filterableFields({ slug: "media", upload: {}, fields: [] }, () => true);
  const onapply = vi.fn(async () => {});
  render(Filter, { props: { fields: media, rows: [], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply } });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  const row = screen.getByRole("group", { name: "Filter 1" });
  await fireEvent.change(within(row).getByLabelText("Field"), { target: { value: "filesize" } });
  const box = within(row).getByLabelText("Value in MB");
  await fireEvent.input(box, { target: { value: "0" } });
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(row.textContent).toContain("must be more than 0.");
  await fireEvent.change(within(row).getByLabelText("Condition"), { target: { value: "gt" } });
  await fireEvent.input(box, { target: { value: "-2" } });
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(row.textContent).toContain("can’t be negative.");
  expect(onapply).not.toHaveBeenCalled();
});

test("images only says why it can't be pressed with every filter in use", () => {
  const media = filterableFields({ slug: "media", upload: {}, fields: [] }, () => true);
  const full: Row[] = Array.from({ length: 20 }, () => ({ field: "createdAt", op: "lt", value: "2026-01-01T00:00:00.000Z" }));
  render(Filter, { props: { fields: media, rows: full, links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply: vi.fn(async () => {}) } });
  const button = screen.getByRole("button", { name: "Images only" });
  // Still focusable, so the reason is announced.
  expect(button.getAttribute("aria-disabled")).toBe("true");
  expect((button as HTMLButtonElement).disabled).toBe(false);
  expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe("That’s as many filters as a list takes (20).");
});

test("no Images only where the file type can't be filtered", () => {
  const media = filterableFields({ slug: "media", upload: {}, fields: [] }, (n) => n !== "mimeType");
  render(Filter, { props: { fields: media, rows: [], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply: vi.fn(async () => {}) } });
  expect(screen.queryByRole("button", { name: "Images only" })).toBeNull();
});

const mediaFields = () => filterableFields({ slug: "media", upload: {}, fields: [] }, () => true);
const IMG: Row = { field: "mimeType", op: "like", value: "image/" };

test("images only can't take an open builder past the most filters", async () => {
  const onapply = vi.fn(async () => {});
  render(Filter, { props: { fields: mediaFields(), rows: [], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply } });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  for (let i = 1; i < 20; i++) await fireEvent.click(screen.getByRole("button", { name: "Add filter" }));
  for (let i = 1; i <= 20; i++) {
    const row = screen.getByRole("group", { name: `Filter ${i}` });
    await fireEvent.change(within(row).getByLabelText("Field"), { target: { value: "filesize" } });
    await fireEvent.input(within(row).getByLabelText("Value in MB"), { target: { value: "1" } });
  }
  const images = screen.getByRole("button", { name: "Images only" });
  expect(images.getAttribute("aria-disabled")).toBe("true");
  await fireEvent.click(images);
  expect(onapply).not.toHaveBeenCalled();
});

test("removing a chip or clearing with the builder open isn't undone by Apply", async () => {
  const onapply = vi.fn(async () => {});
  const size: Row = { field: "filesize", op: "lt", value: 2_000_000 };
  const props = { fields: mediaFields(), rows: [size, IMG], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply };
  const r = render(Filter, { props });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  await fireEvent.click(screen.getByRole("button", { name: "Remove filter: Size is less than 2 MB" }));
  expect(onapply).toHaveBeenLastCalledWith([IMG]);
  await r.rerender({ ...props, rows: [IMG] });
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(onapply).toHaveBeenLastCalledWith([IMG]);

  await r.rerender({ ...props, rows: [size, IMG] });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  await fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
  expect(onapply).toHaveBeenLastCalledWith([]);
  await r.rerender({ ...props, rows: [] });
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(onapply).toHaveBeenLastCalledWith([]);
});

test("images only with the blank first row open applies without asking for its value", async () => {
  const onapply = vi.fn(async () => {});
  const fields = filterableFields({ slug: "media", upload: {}, fields: [{ name: "alt", type: "text" }] }, () => true);
  const props = { fields, rows: [] as Row[], links: new SvelteMap() as LinkCache, schemas: session.schemas, onapply };
  const r = render(Filter, { props });
  await fireEvent.click(screen.getByRole("button", { name: "Filter" }));
  await fireEvent.click(screen.getByRole("button", { name: "Images only" }));
  await r.rerender({ ...props, rows: [IMG] });
  await fireEvent.click(screen.getByRole("button", { name: "Apply filters" }));
  expect(onapply).toHaveBeenCalledTimes(2);
  expect(onapply).toHaveBeenLastCalledWith([IMG]);
  expect(screen.queryByRole("form", { name: "Filters" })).toBeNull();
});
