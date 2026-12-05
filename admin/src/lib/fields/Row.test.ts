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
