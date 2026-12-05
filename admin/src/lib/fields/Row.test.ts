// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, expect, test } from "vitest";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);

const fields = [
  { name: "first", type: "text", admin: { width: "30%" } },
  { name: "last", type: "text" },
];

test("row children take admin.width", async () => {
  const r = renderField("row", { name: undefined, label: undefined, fields }, { other: 1 });
  const first = screen.getByLabelText("First");
  const row = first.closest(".row") as HTMLElement;
  // The width is the child's share of the grid, not also a max-width inside it.
  expect(row.style.getPropertyValue("--cols")).toBe("minmax(0, 30%) minmax(0, 1fr)");
  // A row adds nothing to the data: its children sit at its parent's path.
  await fireEvent.input(first, { target: { value: "Ada" } });
  expect(r.emitted()).toEqual({ other: 1, first: "Ada" });
});

test("a row's children are asked by their parent's path", () => {
  const asked: string[] = [];
  const fieldState = (_f: unknown, path: string) => {
    asked.push(path);
    return { readOnly: false, errors: [], access: { create: true, update: true } };
  };
  renderField("row", { name: undefined, label: undefined, fields }, {}, { path: "seo", fieldState });
  expect(asked).toEqual(["seo.first", "seo.last"]);
});

test("a row with admin.readOnly makes its children read-only", () => {
  // In a group, so the row is drawn as a form draws it, its readOnly worked out there.
  renderField("group", { fields: [{ type: "row", admin: { readOnly: true }, fields }] }, {});
  expect(screen.getByLabelText("First").getAttribute("aria-readonly")).toBe("true");
});

test("a layout in a row takes its width as its column, not again inside it", () => {
  const inner = [{ type: "collapsible", label: "More", admin: { width: "50%" }, fields: [{ name: "note", type: "text" }] }];
  renderField("row", { name: undefined, label: undefined, fields: inner }, {});
  const box = screen.getByRole("button", { name: "More" }).parentElement as HTMLElement;
  expect(getComputedStyle(box).maxWidth).toBe("none");
});
