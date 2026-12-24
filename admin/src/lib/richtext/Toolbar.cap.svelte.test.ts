// @vitest-environment jsdom
import type { JSONContent } from "@tiptap/core";
import { cleanup, fireEvent, screen, within } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import { renderField } from "#lib/fields/test-utils.svelte.ts";

// The server's node limit, made small enough to reach.
vi.mock("./paste.ts", async (actual) => ({ ...(await actual<typeof import("./paste.ts")>()), MAX_GRID: 12 }));

Range.prototype.getClientRects ??= () => [] as unknown as DOMRectList;
Range.prototype.getBoundingClientRect ??= () => new DOMRect();
afterEach(cleanup);

test("a row or column that would take the table past the node limit can't be added", async () => {
  renderField("richText", {}, { type: "doc", content: [{ type: "paragraph" }] } satisfies JSONContent);
  const bar = await screen.findByRole("toolbar", { name: "Thing formatting" });
  await fireEvent.click(within(bar).getByRole("button", { name: "Table" }));
  const menu = within(bar).getByRole("button", { name: "Table" });
  const item = (name: string) => within(bar).getByRole("button", { name }) as HTMLButtonElement;
  await fireEvent.click(menu);
  // 3 × 3: a fourth row makes 12, a fourth column too.
  expect(item("Add row below").disabled).toBe(false);
  expect(item("Add column right").disabled).toBe(false);
  await fireEvent.click(item("Add row below"));
  await fireEvent.click(menu);
  // 4 × 3: a fifth row makes 15, a fourth column 16.
  expect(item("Add row above").disabled).toBe(true);
  expect(item("Add row below").disabled).toBe(true);
  expect(item("Add column left").disabled).toBe(true);
  expect(item("Add column right").disabled).toBe(true);
  expect(item("Delete row").disabled).toBe(false);
});
