// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type SchemaEntry, session } from "#lib/session.svelte.ts";
import { renderField } from "./test-utils.svelte.ts";

const id = (n: number) => `0193a5b2-7c1d-7000-8000-${String(n).padStart(12, "0")}`;
const doc = (n: number) => ({ id: id(n), title: `Review ${n}`, updatedAt: "2026-12-05T10:00:00.000Z" });
const reviews: SchemaEntry = {
  id: "r",
  schemaVersion: 1,
  schema: { slug: "reviews", labels: { singular: "Review", plural: "Reviews" }, fields: [{ name: "title", type: "text" }] },
  builtin: false,
  dataOnly: [],
};
const join = { collection: "reviews", on: "topic" };

beforeEach(() => Object.assign(session, { schemas: [reviews] }));
afterEach(() => {
  cleanup();
  Object.assign(session, { schemas: [] });
});

test("join table pages", async () => {
  const read = vi.fn(async () => ({ id: id(0), meta: { reviews: { docs: [doc(3)], hasNextPage: false } } }));
  renderField("join", join, { docs: [doc(1), doc(2)], hasNextPage: true }, { path: "meta.reviews", context: { read } });
  const table = screen.getByRole("table", { name: /^Thing/ });
  expect(table).toBeTruthy();
  const link = screen.getByRole("link", { name: "Review 1" });
  expect(link.getAttribute("href")).toBe(`/admin/collections/reviews/${id(1)}/`);
  expect((screen.getByRole("button", { name: "Previous page" }) as HTMLButtonElement).disabled).toBe(true);
  await fireEvent.click(screen.getByRole("button", { name: "Next page" }));
  // The document is read again for this join's next page only.
  expect(read).toHaveBeenCalledWith({ depth: 1, select: { meta: true }, joins: { "meta.reviews": { page: 2 } } });
  expect(await screen.findByRole("link", { name: "Review 3" })).toBeTruthy();
  expect(screen.queryByRole("link", { name: "Review 1" })).toBeNull();
  expect(screen.getByText("Page 2")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Next page" }) as HTMLButtonElement).disabled).toBe(true);
  await fireEvent.click(screen.getByRole("button", { name: "Previous page" }));
  // Page 1 is what the form loaded; nothing is read again for it.
  expect(read).toHaveBeenCalledTimes(1);
  expect(screen.getByRole("link", { name: "Review 1" })).toBeTruthy();
});

test("a join is hidden on create, says when it's empty, and when a page fails", async () => {
  renderField("join", join, undefined, { mode: "create" });
  expect(screen.queryByText("Thing")).toBeNull();
  cleanup();
  renderField("join", join, { docs: [], hasNextPage: false });
  expect(screen.getByText("No Reviews link here yet.")).toBeTruthy();
  cleanup();
  const read = vi.fn(async () => Promise.reject(new Error("offline")));
  renderField("join", join, { docs: [doc(1)], hasNextPage: true }, { context: { read } });
  await fireEvent.click(screen.getByRole("button", { name: "Next page" }));
  expect(await screen.findByText(/^Couldn't load page 2:/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Try again" })).toBeTruthy();
});
