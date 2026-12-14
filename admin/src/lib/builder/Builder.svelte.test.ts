// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import Builder from "./Builder.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
const { request } = await import("#lib/api/client.ts");

afterEach(() => {
  cleanup();
  vi.mocked(request).mockReset();
});

test("a type that isn't there shows not found, with a way back", async () => {
  vi.mocked(request).mockRejectedValue(new ApiError({ status: 404, title: "Not Found" }));
  render(Builder, { slug: "gone" });
  expect(await screen.findByRole("heading", { name: "There's no admin page at this address." })).toBeTruthy();
  expect(screen.getByRole("link", { name: "Content types" }).getAttribute("href")).toBe("/admin/content-types/");
});

test("any other failure shows the server's words", async () => {
  vi.mocked(request).mockRejectedValue(new ApiError({ status: 500, title: "Internal Server Error", detail: "It broke." }));
  render(Builder, { slug: "posts" });
  expect((await screen.findByRole("alert")).textContent).toContain("It broke.");
});

test("leaving aborts the loads", () => {
  const signals: AbortSignal[] = [];
  vi.mocked(request).mockImplementation((_m, _p, opts) => {
    signals.push(opts!.signal!);
    return new Promise(() => {});
  });
  const { unmount } = render(Builder, { slug: "posts" });
  expect(signals).toHaveLength(2);
  unmount();
  expect(signals.every((s) => s.aborted)).toBe(true);
});

test("a new type loads the other schemas too", async () => {
  vi.mocked(request).mockResolvedValue({ docs: [] });
  render(Builder, { kind: "global" });
  expect(vi.mocked(request).mock.calls.map(([, p]) => p)).toEqual(["/api/admin/collections"]);
  expect(await screen.findByRole("heading", { name: "Add new" })).toBeTruthy();
});
