// @vitest-environment jsdom
// The Account page mounts the edit screen for your own profile (U7): no route params to read.
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, session, type SchemaEntry } from "#lib/session.svelte.ts";
import Edit from "./Edit.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/account/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const fieldAnswers = { name: { read: true, create: true, update: true } };
const usersAccess = { read: true, create: true, update: true, delete: true, fields: fieldAnswers } as unknown as Access["collections"][string];
const access: Access = { collections: { users: usersAccess }, globals: {}, schemas: false, users: true };
const users: SchemaEntry = { id: "users", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", admin: { useAsTitle: "name" }, fields: [{ name: "name", type: "text" }] } };
const ann = { id: "u1", email: "ann@example.com", role: "admin" };

const fetchMock = vi.fn(async (url: string) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/users/u1/access") return answer({ update: true, fields: fieldAnswers });
  if (path === "/api/users/u1") return answer({ id: "u1", name: "Ann", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/users/u2/access") return answer({ update: true, fields: fieldAnswers });
  if (path === "/api/users/u2") return answer({ id: "u2", name: "Bob", updatedAt: "2026-12-01T00:00:00.000Z" });
  throw new Error(`unexpected ${url}`);
});

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  Object.assign(session, { me: ann, access, schemas: [users] });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.unstubAllGlobals();
});

test("Edit mounts from props with no route params", async () => {
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  expect(((await screen.findByRole("textbox", { name: "Name" })) as HTMLInputElement).value).toBe("Ann");
  const read = fetchMock.mock.calls.map(([u]) => new URL(u, "https://cms.test")).find((u) => u.pathname === "/api/users/u1");
  expect(read?.searchParams.get("depth")).toBe("1");
  // Your own profile: no crumb back to the users list, and no "Add new".
  expect(screen.queryByRole("link", { name: "Users" })).toBeNull();
  expect(screen.queryByText(/Add new/)).toBeNull();
  expect(document.querySelector(".crumb")).toBeNull();
});

test("a new id prop loads that document", async () => {
  const { rerender } = render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  expect(((await screen.findByRole("textbox", { name: "Name" })) as HTMLInputElement).value).toBe("Ann");
  await rerender({ mode: "edit", slug: "users", id: "u2", account: true });
  await vi.waitFor(() => expect((screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement).value).toBe("Bob"));
});
