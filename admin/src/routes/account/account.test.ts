// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { goto } from "$app/navigation";
import { type Access, session, type SchemaEntry } from "#lib/session.svelte.ts";
import { t } from "#lib/i18n/t.ts";
import TopBar from "#lib/ui/TopBar.svelte";
import Shell from "./Shell.test.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/account/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const fieldAnswers = { name: { read: true, create: true, update: true } };
// An Author: no users ability, and the users collection answers as it does for anyone signed in.
const usersAccess = { read: true, create: false, update: "conditional", delete: false, fields: fieldAnswers } as unknown as Access["collections"][string];
const author: Access = { collections: { users: usersAccess }, globals: {}, schemas: false, users: false };
const users: SchemaEntry = { id: "users", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", admin: { useAsTitle: "name" }, fields: [{ name: "name", type: "text" }] } };
const aubrey = { id: "u1", email: "aubrey@example.com", role: "author", name: "Aubrey" };

const fetchMock = vi.fn(async (url: string) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/admin/roles") return answer({ docs: [] });
  if (path === "/api/users/u1/access") return answer({ update: true, fields: fieldAnswers });
  if (path === "/api/users/u1") return answer({ ...aubrey, updatedAt: "2026-12-01T00:00:00.000Z" });
  throw new Error(`unexpected ${url}`);
});

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  Object.assign(session, { me: aubrey, access: author, schemas: [users] });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.mocked(goto).mockClear();
  vi.unstubAllGlobals();
});

test("Profile is the current tab, under one Your account heading", () => {
  render(Shell);
  expect(screen.getByRole("heading", { level: 1, name: "Your account" })).toBeTruthy();
  const tabs = screen.getByRole("navigation", { name: "Your account" });
  const profile = screen.getByRole("link", { name: "Profile" });
  expect(tabs.contains(profile)).toBe(true);
  expect(profile.getAttribute("href")).toBe("/admin/account/");
  expect(profile.getAttribute("aria-current")).toBe("page");
});

test.each([
  ["the form", () => {}],
  ["the text-only profile", () => (session.schemas = [])],
])("one main holds the heading, the tabs and %s", async (_, setup) => {
  setup();
  render(Shell);
  await screen.findByRole("heading", { level: 2 });
  const mains = screen.getAllByRole("main");
  expect(mains).toHaveLength(1);
  expect(mains[0].contains(screen.getByRole("heading", { level: 1, name: "Your account" }))).toBe(true);
  expect(mains[0].contains(screen.getByRole("navigation", { name: "Your account" }))).toBe(true);
  expect(mains[0].contains(screen.getByRole("heading", { level: 2 }))).toBe(true);
});

test("without the users ability, your own profile form shows (C8), and the page stays put (C7)", async () => {
  render(Shell);
  expect(((await screen.findByRole("textbox", { name: "Name" })) as HTMLInputElement).value).toBe("Aubrey");
  expect(fetchMock.mock.calls.some(([u]) => new URL(u, "https://cms.test").pathname === "/api/users/u1")).toBe(true);
  expect(screen.queryByText(/permission/i)).toBeNull();
  expect(screen.getAllByRole("heading", { level: 1 })).toHaveLength(1);
  expect(goto).not.toHaveBeenCalled();
  expect(document.title).toBe("Your account · TachyonCMS admin");
});

test("without the users schema the profile is text with a line why", () => {
  session.schemas = [];
  render(Shell);
  expect(screen.getByText("Email: aubrey@example.com")).toBeTruthy();
  expect(screen.getByText("Role: Author")).toBeTruthy();
  expect(screen.getByText("Your profile has fields you can't see here. Ask an Admin if something needs changing.")).toBeTruthy();
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(fetchMock).not.toHaveBeenCalled();
});

test("the menu has Your account above Sign out", () => {
  render(TopBar);
  const menu = document.getElementById("account-menu")!;
  const link = screen.getByRole("link", { name: "Your account", hidden: true });
  const out = screen.getByRole("button", { name: "Sign out", hidden: true });
  expect(menu.contains(link)).toBe(true);
  expect(link.getAttribute("href")).toBe("/admin/account/");
  expect(link.compareDocumentPosition(out) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

test("a profile that can't be read says so under the one h1", () => {
  session.access = { ...author, collections: {} };
  render(Shell);
  expect(screen.getAllByRole("heading", { level: 1 })).toHaveLength(1);
  expect(screen.getByRole("heading", { level: 2 }).textContent).toBe(t("errors.notFound"));
});
