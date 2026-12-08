// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import Gate from "./Gate.test.svelte";
import List from "./+page.svelte";
import Create from "./new/+page.svelte";
import Builder from "./edit/[slug]/+page.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
const { request } = await import("#lib/api/client.ts");

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
});
afterEach(() => {
  cleanup();
  vi.mocked(request).mockReset();
  vi.unstubAllGlobals();
});

test.each([
  ["the list", List],
  ["create", Create],
  ["the builder", Builder],
])("without the Schemas ability, %s shows the refusal and fetches nothing", (_, Page) => {
  render(Gate, { Page });
  expect(screen.getByText("You don't have permission to change content types.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Dashboard" }).getAttribute("href")).toBe("/admin/");
  expect(request).not.toHaveBeenCalled();
  expect(fetch).not.toHaveBeenCalled();
});

test("with it, the route renders and the refusal doesn't", () => {
  session.access = { collections: {}, globals: {}, schemas: true, users: false };
  render(Gate, { Page: List });
  expect(screen.queryByText("You don't have permission to change content types.")).toBeNull();
});

test("nothing under content-types loads before the gate: no +page.ts or +layout.ts", () => {
  const found = Object.keys(import.meta.glob("./**/+{page,layout}.{ts,js}"));
  expect(found).toEqual([]);
});
