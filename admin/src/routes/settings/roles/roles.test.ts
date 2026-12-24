// @vitest-environment jsdom
// Roles (D10): the built-in and custom roles, in words, with how many people hold each.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import type { Role } from "#lib/users/roles.ts";
import Roles from "./+page.svelte";

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const builtIn: Role[] = [
  { slug: "admin", name: "Admin", builtin: true, abilities: { content: "all", schemas: true, users: true }, holders: 1 },
  { slug: "editor", name: "Editor", builtin: true, abilities: { content: "all", schemas: false, users: false }, holders: 2 },
  { slug: "author", name: "Author", builtin: true, abilities: { content: "own", schemas: false, users: false }, holders: 4 },
  { slug: "viewer", name: "Viewer", builtin: true, abilities: { content: "read", schemas: false, users: false }, holders: 0 },
];
const reviewer: Role = { slug: "reviewer", name: "Reviewer", builtin: false, abilities: { content: "own", schemas: false, users: true }, holders: 1 };
const serve = (docs: Role[]) => vi.stubGlobal("fetch", vi.fn(async () => answer({ docs })));
const rowsOf = (table: HTMLElement) =>
  within(table)
    .getAllByRole("row")
    .slice(1)
    .map((r) => [...r.children].map((c) => c.textContent!.trim()));

beforeEach(() => {
  session.access = { collections: {}, globals: {}, schemas: false, users: true };
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
  session.me = null;
});

test("built-in roles show the admin's words and counts, no actions", async () => {
  serve([...builtIn, reviewer]);
  render(Roles);
  expect(screen.getByRole("heading", { level: 1, name: "Roles" })).toBeTruthy();
  const table = await screen.findByRole("table", { name: "Built in" });
  // The caption names the table and its scrolling region, once each.
  const region = screen.getByRole("region", { name: "Built in" });
  expect(region.hasAttribute("aria-label")).toBe(false);
  expect(region.contains(table)).toBe(true);
  expect(rowsOf(table)).toEqual([
    ["Admin", "Everything: all content, content types, people", "1 person"],
    ["Editor", "Writes and publishes any content", "2 people"],
    ["Author", "Writes their own content; can't publish", "4 people"],
    ["Viewer", "Reads content; can't change anything", "0 people"],
  ]);
  // Each count opens the Users list, unfiltered: it can't filter by role yet.
  expect(within(table).getByRole("link", { name: "2 people" }).getAttribute("href")).toBe("/admin/collections/users/");
  expect(within(table).getAllByRole("link")).toHaveLength(4);
  expect(within(table).queryByRole("button")).toBeNull();
  // A custom role's words come from its abilities.
  expect(rowsOf(screen.getByRole("table", { name: "Custom" }))).toEqual([["Reviewer", "Writes their own content; can't publish. Manages people.", "1 person"]]);
  expect(vi.mocked(fetch).mock.calls.map((c) => String(c[0]))).toEqual(["/api/admin/roles"]);
});

test("no custom roles says when to add one", async () => {
  serve(builtIn);
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  expect(screen.queryByRole("table", { name: "Custom" })).toBeNull();
  const empty = screen.getByText(/^No custom roles yet\./);
  expect(empty.textContent).toBe("No custom roles yet. Add role when the four built-in ones don't fit.");
  expect(within(empty).getByRole("button", { name: "Add role" })).toBeTruthy();
});

test("a re-read that takes focus with it puts it on the heading", async () => {
  serve(builtIn);
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  screen.getAllByRole("button", { name: "Add role" })[0]!.focus();
  // An access change swaps the page out and back (D19), so the focused button goes.
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
  await screen.findByText("You don't have permission to manage users.");
  session.access = { collections: {}, globals: {}, schemas: false, users: true };
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Roles" })));
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("Add role opens the dialog, and a saved role shows in Custom", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  session.me = { id: "u1", email: "a@example.com", role: "admin", abilities: { content: "all", schemas: true, users: true } };
  let docs = builtIn;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (_url: string, init?: RequestInit) => {
      if (init?.method !== "POST") return answer({ docs });
      const made = { ...(JSON.parse(String(init.body)) as Role), builtin: false, holders: 0 };
      docs = [...builtIn, made];
      return answer(made);
    }),
  );
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  const [, inline] = screen.getAllByRole("button", { name: "Add role" });
  await fireEvent.click(inline!);
  const dialog = screen.getByRole("dialog", { name: "Add role" });
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Reviewer" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  const custom = await screen.findByRole("table", { name: "Custom" });
  expect(rowsOf(custom)).toEqual([["Reviewer", "Reads content; can't change anything", "0 people"]]);
  expect(screen.queryByRole("dialog")).toBeNull();
  // The button that opened it went with the empty state: focus lands on the heading.
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Roles" })));
});

test("without your abilities known, Add role still opens and gives only what anyone may", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  session.me = { id: "u1", email: "a@example.com", role: "reviewer" };
  serve(builtIn);
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  await fireEvent.click(screen.getAllByRole("button", { name: "Add role" })[0]!);
  const dialog = screen.getByRole("dialog", { name: "Add role" });
  expect((within(dialog).getByRole("radio", { name: /Write their own/ }) as HTMLInputElement).disabled).toBe(true);
  expect(within(dialog).getByText("You can't give more than your own role can do.")).toBeTruthy();
});

test("a failed load shows the server's sentence, not empty tables", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ title: "Server error" }), { status: 500, headers: { "content-type": "application/problem+json" } })));
  render(Roles);
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByRole("table")).toBeNull();
});

test("without the ability the roles route fetches nothing", async () => {
  vi.stubGlobal("fetch", vi.fn());
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
  render(Roles);
  expect(screen.getByRole("heading", { level: 1, name: "Roles" })).toBeTruthy();
  expect(await screen.findByText("You don't have permission to manage users.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Dashboard" }).getAttribute("href")).toBe("/admin/");
  // Your own account is on the users routes' refusal, not this one.
  expect(screen.queryByText(/Change your own account/)).toBeNull();
  expect(fetch).not.toHaveBeenCalled();
});
