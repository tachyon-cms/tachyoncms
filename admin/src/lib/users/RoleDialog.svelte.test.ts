// @vitest-environment jsdom
// Add or edit a role (D11): the slug, the abilities a manager may give, and what the server says.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { reSignIn, session } from "#lib/session.svelte.ts";
import RoleDialog from "./RoleDialog.svelte";
import { rolesText, type Abilities, type Me, type Role } from "./roles.ts";

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const problem = (status: number, body: Record<string, unknown>) =>
  new Response(JSON.stringify({ status, title: "Refused", ...body }), { status, headers: { "content-type": "application/problem+json" } });
const ALL: Abilities = { content: "all", schemas: true, users: true };
const admin: Me = { role: "admin", abilities: ALL };
// A manager: writes their own content and manages people, nothing more.
const manager: Me = { role: "reviewer", abilities: { content: "own", schemas: false, users: true } };
const reviewer: Role = { slug: "reviewer", name: "Reviewer", builtin: false, abilities: manager.abilities, holders: 3 };

let write: (body: Record<string, unknown>) => Response = (b) => json({ ...b, builtin: false }, 201);
let me = () => json(session.me);
const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/auth/me") return me();
  if (path === "/api/auth/login") return json({ user: session.me });
  if (path === "/api/access") return json(session.access);
  if (path === "/api/schemas") return json({ docs: [] });
  if (path.startsWith("/api/admin/roles")) return write(JSON.parse(String(init?.body)) as Record<string, unknown>);
  throw new Error(`unexpected ${url}`);
});
const writes = () => fetchMock.mock.calls.filter(([u]) => u.startsWith("/api/admin/roles")).map(([u, i]) => ({ url: u, method: i?.method, body: JSON.parse(String(i?.body)) as unknown }));
const open = (props: { role?: Role | null; me?: Me } = {}) => {
  const onsaved = vi.fn();
  const oncancel = vi.fn();
  const r = render(RoleDialog, { props: { role: props.role ?? null, me: props.me ?? admin, onsaved, oncancel } });
  return { ...r, onsaved, oncancel, dialog: screen.getByRole("dialog") };
};
const describedBy = (el: HTMLElement) =>
  (el.getAttribute("aria-describedby") ?? "")
    .split(" ")
    .map((id) => document.getElementById(id)?.textContent?.trim());

beforeEach(async () => {
  await rolesText();
  vi.stubGlobal("fetch", fetchMock);
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Object.assign(session, { me: { id: "u1", email: "a@example.com", role: "reviewer", abilities: manager.abilities }, access: { collections: {}, globals: {}, schemas: false, users: true } });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.unstubAllGlobals();
  write = (b) => json({ ...b, builtin: false }, 201);
  me = () => json(session.me);
  session.expired = false;
});

test("the slug follows the name until changed, then is fixed once saved", async () => {
  const { dialog, onsaved } = open();
  expect(screen.getByRole("dialog", { name: "Add role" })).toBe(dialog);
  const name = within(dialog).getByRole("textbox", { name: "Name" });
  await fireEvent.input(name, { target: { value: "Senior editor!" } });
  expect(within(dialog).getByText("senior_editor")).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Change slug" }));
  const slug = within(dialog).getByRole("textbox", { name: "Slug" }) as HTMLInputElement;
  expect(slug.value).toBe("senior_editor");
  await waitFor(() => expect(document.activeElement).toBe(slug));
  // Changed by hand: the name no longer moves it.
  await fireEvent.input(name, { target: { value: "Senior editor two" } });
  await fireEvent.input(slug, { target: { value: "senior" } });
  await fireEvent.click(within(dialog).getByRole("radio", { name: /Write their own/ }));
  await fireEvent.click(within(dialog).getByRole("checkbox", { name: /Manage people and roles/ }));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
  expect(writes()).toEqual([
    { url: "/api/admin/roles", method: "POST", body: { slug: "senior", name: "Senior editor two", abilities: { content: "own", schemas: false, users: true } } },
  ]);
  cleanup();
  fetchMock.mockClear();

  // Saved, the slug is text with no way to change it, and isn't sent.
  const edit = open({ role: { ...reviewer, holders: 0 } });
  expect(screen.getByRole("dialog", { name: "Edit role" })).toBe(edit.dialog);
  expect(within(edit.dialog).getByText("reviewer")).toBeTruthy();
  expect(within(edit.dialog).queryByRole("button", { name: "Change slug" })).toBeNull();
  expect(within(edit.dialog).queryByRole("textbox", { name: "Slug" })).toBeNull();
  // Nobody holds it: no sentence about who it changes.
  expect(within(edit.dialog).queryByText(/Changes what/)).toBeNull();
  await fireEvent.input(within(edit.dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Checker" } });
  await fireEvent.click(within(edit.dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(edit.onsaved).toHaveBeenCalledTimes(1));
  expect(writes()).toEqual([{ url: "/api/admin/roles/reviewer", method: "PUT", body: { name: "Checker", abilities: manager.abilities } }]);
});

test("a blank name is said on Name before anything is sent", async () => {
  const { dialog } = open();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  const name = within(dialog).getByRole("textbox", { name: "Name" });
  await waitFor(() => expect(document.activeElement).toBe(name));
  expect(name.getAttribute("aria-invalid")).toBe("true");
  expect(describedBy(name)).toEqual(["Give the role a name."]);
  // The slug isn't blamed for a name that isn't there, and still follows the name typed next.
  expect(within(dialog).queryByRole("textbox", { name: "Slug" })).toBeNull();
  expect(writes()).toEqual([]);
  await fireEvent.input(name, { target: { value: "Night shift" } });
  expect(within(dialog).getByText("night_shift")).toBeTruthy();
});

test("Name has the first focus, and the slug note shows only when adding", async () => {
  const { dialog } = open();
  await waitFor(() => expect(document.activeElement).toBe(within(dialog).getByRole("textbox", { name: "Name" })));
  expect(within(dialog).getByText("The slug can't change once the role is saved.")).toBeTruthy();
  cleanup();
  const edit = open({ role: reviewer });
  await waitFor(() => expect(document.activeElement).toBe(within(edit.dialog).getByRole("textbox", { name: "Name" })));
  expect(within(edit.dialog).queryByText("The slug can't change once the role is saved.")).toBeNull();
});

test("an Admin can give every ability", () => {
  const { dialog } = open();
  const choices = [...within(dialog).getAllByRole("radio"), ...within(dialog).getAllByRole("checkbox")] as HTMLInputElement[];
  expect(choices).toHaveLength(5);
  for (const c of choices) expect(c.disabled).toBe(false);
  expect(within(dialog).queryByText("You can't give more than your own role can do.")).toBeNull();
});

test("a manager can't add a role with the admin slug", async () => {
  const { dialog } = open({ me: manager });
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Admin" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  const slug = (await within(dialog).findByRole("textbox", { name: "Slug" })) as HTMLInputElement;
  expect(slug.getAttribute("aria-invalid")).toBe("true");
  expect(describedBy(slug)).toContain("Only an Admin can use the slug admin.");
  expect(writes()).toEqual([]);
});

test("a built-in role opens read-only, even for an Admin", () => {
  const { dialog } = open({ role: { ...reviewer, slug: "editor", name: "Editor", builtin: true, abilities: { content: "all", schemas: false, users: false } } });
  expect(screen.getByRole("dialog", { name: "View role" })).toBe(dialog);
  expect(describedBy(dialog)).toEqual(["Built-in roles can't be changed."]);
  // Read-only, not disabled, so the keyboard still reaches it.
  const field = within(dialog).getByRole("textbox", { name: "Name" }) as HTMLInputElement;
  expect([field.readOnly, field.disabled]).toEqual([true, false]);
  expect(within(dialog).queryByRole("button", { name: "Save" })).toBeNull();
});

test("a manager's choices past their own are disabled", async () => {
  const { dialog } = open({ me: manager });
  const limit = "You can't give more than your own role can do.";
  const all = within(dialog).getByRole("radio", { name: /Write and publish anything/ }) as HTMLInputElement;
  const schemas = within(dialog).getByRole("checkbox", { name: /Change content types/ }) as HTMLInputElement;
  for (const past of [all, schemas]) {
    expect(past.disabled).toBe(true);
    expect(describedBy(past)).toContain(limit);
  }
  for (const within_ of [within(dialog).getByRole("radio", { name: /Write their own/ }), within(dialog).getByRole("checkbox", { name: /Manage people and roles/ })] as HTMLInputElement[]) {
    expect(within_.disabled).toBe(false);
    expect(describedBy(within_)).not.toContain(limit);
  }
  cleanup();

  // A role that does more than theirs opens read-only, and says who can change it.
  const beyond = open({ role: { ...reviewer, slug: "chief", name: "Chief", abilities: { content: "all", schemas: false, users: true } }, me: manager });
  // Read with the title, so it's heard on opening.
  expect(describedBy(beyond.dialog)).toEqual(["Only an Admin can change this role."]);
  expect(screen.getByRole("dialog", { name: "View role" })).toBe(beyond.dialog);
  expect((within(beyond.dialog).getByRole("textbox", { name: "Name" }) as HTMLInputElement).readOnly).toBe(true);
  for (const box of [...within(beyond.dialog).getAllByRole("radio"), ...within(beyond.dialog).getAllByRole("checkbox")] as HTMLInputElement[]) expect(box.disabled).toBe(true);
  expect(within(beyond.dialog).queryByRole("button", { name: "Save" })).toBeNull();
  await fireEvent.click(within(beyond.dialog).getByRole("button", { name: "Cancel" }));
  expect(beyond.oncancel).toHaveBeenCalledWith(false);
});

test("a taken slug lands on Slug", async () => {
  write = () => problem(409, { title: "Conflict", detail: "role `reviewer` already exists" });
  const { dialog, onsaved, oncancel } = open();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Reviewer" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  const slug = (await within(dialog).findByRole("textbox", { name: "Slug" })) as HTMLInputElement;
  expect(slug.value).toBe("reviewer");
  expect(slug.getAttribute("aria-invalid")).toBe("true");
  expect(describedBy(slug)).toContain("role `reviewer` already exists");
  await waitFor(() => expect(document.activeElement).toBe(slug));
  expect(onsaved).not.toHaveBeenCalled();
  // A 422 on name lands on Name; a 403 is the server's sentence, in the dialog.
  write = () => problem(422, { errors: [{ path: "name", message: "is required" }] });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  const name = within(dialog).getByRole("textbox", { name: "Name" });
  await waitFor(() => expect(describedBy(name)).toEqual(["is required"]));
  write = () => problem(422, { errors: [{ path: "slug", message: "use lowercase letters" }] });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  await waitFor(() => expect(describedBy(slug)).toContain("use lowercase letters"));
  expect(slug.getAttribute("aria-invalid")).toBe("true");
  write = () => problem(403, { detail: "Only an Admin can give out abilities you don't have yourself." });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  expect((await within(dialog).findByRole("alert")).textContent).toContain("Only an Admin can give out abilities you don't have yourself.");
  expect(name.getAttribute("aria-invalid")).toBeNull();
  // Cancel after a refusal tells the page, which reads the list again.
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(oncancel).toHaveBeenCalledWith(true);
});

test("unticking Users on your own role warns that you'll lose this screen", async () => {
  const lockout = "This is your own role. Without this, you lose this screen, and only someone who manages people can give it back.";
  const { dialog, onsaved } = open({ role: reviewer, me: manager });
  // The checkboxes are a group of their own, named for what they are.
  expect(within(dialog).getByRole("group", { name: "People and content types" })).toBeTruthy();
  const users = within(dialog).getByRole("checkbox", { name: /Manage people and roles/ });
  expect(within(dialog).queryByText(lockout)).toBeNull();
  await fireEvent.click(users);
  expect(describedBy(users)).toContain(lockout);
  expect(describedBy(within(dialog).getByRole("button", { name: "Save" }))).toContain(lockout);
  await fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(onsaved).toHaveBeenCalledWith({ name: "Reviewer", refreshed: expect.any(Promise) }));
  cleanup();
  // Someone else's role: no warning.
  const other = open({ role: { ...reviewer, slug: "night", name: "Night" }, me: manager });
  await fireEvent.click(within(other.dialog).getByRole("checkbox", { name: /Manage people and roles/ }));
  expect(within(other.dialog).queryByText(lockout)).toBeNull();
});

test("editing your own role reloads access", async () => {
  write = (b) => json({ slug: "reviewer", builtin: false, ...b });
  const { dialog, onsaved } = open({ role: reviewer, me: manager });
  // C22: who it changes, counted, above Save.
  expect(describedBy(within(dialog).getByRole("button", { name: "Save" }))).toEqual(["Changes what 3 people can do, from their next click."]);
  await fireEvent.click(within(dialog).getByRole("radio", { name: /Read only/ }));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(onsaved).toHaveBeenCalledTimes(1));
  await waitFor(() => expect(fetchMock.mock.calls.some(([u]) => u === "/api/auth/me")).toBe(true));
  cleanup();
  fetchMock.mockClear();

  // Someone else's role: nothing to reload.
  const other = open({ role: { ...reviewer, slug: "helper", name: "Helper", holders: 1 }, me: manager });
  expect(within(other.dialog).getByText("Changes what 1 person can do, from their next click.")).toBeTruthy();
  await fireEvent.click(within(other.dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => expect(other.onsaved).toHaveBeenCalledTimes(1));
  await new Promise((r) => setTimeout(r, 20));
  expect(fetchMock.mock.calls.some(([u]) => u === "/api/auth/me")).toBe(false);
});

test("a write held for re-sign-in is never sent once the dialog has gone", async () => {
  let posts = 0;
  write = (b) => (++posts === 1 ? problem(401, {}) : json({ ...b, builtin: false }, 201));
  me = () => problem(401, {});
  const { dialog, unmount } = open();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Reviewer" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  await waitFor(() => expect(session.expired).toBe(true));
  unmount();
  me = () => json(session.me);
  expect(await reSignIn("a@example.com", "pw")).toBe("same");
  await new Promise((r) => setTimeout(r, 20));
  expect(writes()).toHaveLength(1);
});
