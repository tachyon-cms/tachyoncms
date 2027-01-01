// @vitest-environment jsdom
// The Account page mounts the edit screen for your own profile (U7): no route params to read.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { beforeNavigate, goto } from "$app/navigation";
import { page } from "$app/state";
import { t } from "#lib/i18n/t.ts";
import { accountHref, docHref, listHref } from "#lib/nav.ts";
import { type Access, reSignIn, session, type SchemaEntry } from "#lib/session.svelte.ts";
import Edit from "./Edit.svelte";
import source from "./Edit.svelte?raw";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/account/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
// The Account box's chunk can fail to load once (a dropped connection, say), then load.
let boxFails = 0;
vi.mock("#lib/users/AccountBox.svelte", async (original) => {
  if (boxFails > 0) {
    boxFails--;
    throw new TypeError("Failed to fetch dynamically imported module");
  }
  return original();
});

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const fieldAnswers = { name: { read: true, create: true, update: true } };
const usersAccess = { read: true, create: true, update: true, delete: true, fields: fieldAnswers } as unknown as Access["collections"][string];
const access: Access = { collections: { users: usersAccess }, globals: {}, schemas: false, users: true };
const users: SchemaEntry = { id: "users", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", admin: { useAsTitle: "name" }, fields: [{ name: "name", type: "text" }] } };
const ann = { id: "u1", email: "ann@example.com", role: "admin" };

const problem = (status: number, body: object) => new Response(JSON.stringify({ status, title: "Forbidden", ...body }), { status, headers: { "content-type": "application/problem+json" } });
// The PATCH's answers, in order; once used up, each PATCH is answered with what it sent.
const patches: (Response | Promise<Response>)[] = [];
// The create POST's answers, in order; once used up, the new user u9.
const posts: (Response | Promise<Response>)[] = [];
// Whether `me` answers 401: a write refused then is held for re-sign-in.
let signedOut = false;
let rolesFail = false;
const author_ = { slug: "author", name: "Author", builtin: true, abilities: { content: "own", schemas: false, users: false } };
const editor = { slug: "editor", name: "Editor", builtin: true, abilities: { content: "all", schemas: false, users: false } };
const reviewer = { slug: "reviewer", name: "Reviewer", builtin: false, abilities: { content: "read", schemas: false, users: false } };
const admin = { slug: "admin", name: "Admin", builtin: true, abilities: { content: "all", schemas: true, users: true }, holders: 2 };
let bobRole = "author";
// Bob's name as the server has it, for a save that finds the account changed there.
let bobName = "Bob";
// Ann's name as the server has it, for a save that finds it changed there.
let annName = "Ann";
// What the roles list answers, read by each GET.
let roles: object[] = [author_];

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (init?.method === "POST" && path === "/api/users") {
    const stored = JSON.parse(String(init.body)) as Record<string, unknown>;
    delete stored.password;
    return posts.shift() ?? answer({ id: "u9", ...stored, updatedAt: "2026-12-02T00:00:00.000Z" });
  }
  if (init?.method === "DELETE" && path === "/api/users/u2") return new Response(null, { status: 204 });
  if (init?.method === "PATCH") return patches.shift() ?? answer({ id: "u1", name: "Ann", email: "ann@example.com", role: "author", updatedAt: "2026-12-02T00:00:00.000Z", ...(JSON.parse(String(init.body)) as object) });
  if (path === "/api/admin/roles") return rolesFail ? problem(500, { title: "Server error" }) : answer({ docs: roles });
  if (path === "/api/auth/me") return signedOut ? problem(401, { title: "Unauthorized" }) : answer(session.me);
  if (path === "/api/auth/login") return answer({ user: session.me });
  if (path === "/api/access") return answer(session.access);
  if (path === "/api/admin/collections") return answer({ docs: session.schemas });
  if (path === "/api/users/u1/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (path === "/api/users/u1") return answer({ id: "u1", name: annName, email: "ann@example.com", role: "author", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/users/u2/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (path === "/api/users/u2") return answer({ id: "u2", name: bobName, email: "bob@example.com", role: bobRole, updatedAt: "2026-12-01T00:00:00.000Z" });
  throw new Error(`unexpected ${url}`);
});

// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  Object.assign(session, { me: ann, access, schemas: [users] });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  patches.length = 0;
  posts.length = 0;
  page.state = {};
  signedOut = false;
  session.expired = false;
  rolesFail = false;
  roles = [author_];
  bobRole = "author";
  bobName = "Bob";
  annName = "Ann";
  vi.mocked(goto).mockClear();
  vi.unstubAllGlobals();
});

// First in the file: once the box has loaded, the module is kept and can't fail again.
test("a box that fails to load twice offers a reload instead of Try again", async () => {
  boxFails = 2;
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  await fireEvent.click(await screen.findByRole("button", { name: "Try again" }));
  expect(await screen.findByRole("button", { name: "Reload" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  expect(screen.getByRole("alert").textContent).toContain(t("errors.network"));
});

test("a box that fails to load says so with Try again, which loads it", async () => {
  boxFails = 1;
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  const again = await screen.findByRole("button", { name: "Try again" });
  expect(screen.getByRole("alert").textContent).toContain(t("errors.network"));
  expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
  await fireEvent.click(again);
  expect(await screen.findByRole("button", { name: "Save" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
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

// Your own account (D14) as an Author: no users ability, so an email change asks for the password.
const author = { ...access, users: false };
const sent = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "PATCH").map(([, init]) => JSON.parse(String(init!.body)) as Record<string, unknown>);
const save = () => screen.getByRole("button", { name: "Save" }) as HTMLButtonElement;
async function changeEmail() {
  session.access = author;
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  const email = (await screen.findByRole("textbox", { name: "Email" })) as HTMLInputElement;
  expect(save().disabled).toBe(true);
  await fireEvent.input(email, { target: { value: "ann@new.example" } });
  await fireEvent.input(screen.getByLabelText(/^Current password/), { target: { value: "hunter2-hunter2" } });
  return email;
}

test("an email change alone enables Save and goes in the one PATCH, then the box clears", async () => {
  const email = await changeEmail();
  expect(save().disabled).toBe(false);
  await fireEvent.click(save());
  await vi.waitFor(() => expect(sent()).toEqual([{ email: "ann@new.example", currentPassword: "hunter2-hunter2" }]));
  // The password is gone with the field, the new address stays, and nothing is left to save.
  await vi.waitFor(() => expect(screen.queryByLabelText(/^Current password/)).toBeNull());
  expect(email.value).toBe("ann@new.example");
  expect(save().disabled).toBe(true);
  // D14: the session is read again, so the menu shows a new name.
  await vi.waitFor(() => expect(fetchMock.mock.calls.some(([u]) => String(u).endsWith("/api/auth/me"))).toBe(true));
});

test("a 403 coded current_password lands under the field, never as a banner", async () => {
  patches.push(problem(403, { detail: "Confirm your current password (currentPassword) to change your email.", code: "current_password" }));
  await changeEmail();
  await fireEvent.click(save());
  const wrong = "That password isn't right, or there have been too many tries. After too many, you're locked out for 15 minutes, or however long this server is set to.";
  const field = screen.getByLabelText(/^Current password/);
  await vi.waitFor(() => expect(document.getElementById(field.getAttribute("aria-describedby") ?? "")?.textContent).toBe(wrong));
  expect(screen.queryByText(/Confirm your current password/)).toBeNull();
  // What was typed stays, to fix.
  expect((field as HTMLInputElement).value).toBe("hunter2-hunter2");
});

test("a 403 without the code shows the server's sentence, not the wrong-password one", async () => {
  patches.push(problem(403, { detail: "You can't change this account." }));
  await changeEmail();
  await fireEvent.click(save());
  expect(await screen.findByText("You can't change this account.")).toBeTruthy();
  expect(screen.queryByText(/That password isn't right/)).toBeNull();
});

test("an empty current password is asked for before anything is sent", async () => {
  session.access = author;
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  await fireEvent.input(await screen.findByRole("textbox", { name: "Email" }), { target: { value: "ann@new.example" } });
  await fireEvent.click(save());
  expect((await screen.findAllByText("Enter your current password to change your email.")).length).toBeGreaterThan(0);
  expect(sent()).toEqual([]);
});

test("a stale save that only moved in time sends the account keys again, once", async () => {
  patches.push(problem(409, { title: "Conflict", code: "stale" }));
  await changeEmail();
  await fireEvent.click(save());
  await vi.waitFor(() => expect(sent()).toHaveLength(2));
  expect(sent().map((b) => b.email)).toEqual(["ann@new.example", "ann@new.example"]);
});

test("Keep editing gives focus back to Save after a click that didn't focus it (Safari)", async () => {
  session.access = author;
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  await screen.findByRole("textbox", { name: "Email" });
  await fireEvent.input(screen.getByRole("textbox", { name: "Name" }), { target: { value: "Ann B" } });
  patches.push(problem(409, { title: "Conflict", code: "stale" }));
  annName = "Annie";
  // A click, as Safari's, leaves focus on the page.
  (document.activeElement as HTMLElement).blur();
  await fireEvent.click(save());
  await fireEvent.click(await screen.findByRole("button", { name: "Keep editing" }));
  await vi.waitFor(() => expect(document.activeElement).toBe(save()));
});

test("Ctrl+S saves nothing under a field's own dialog, which has no modal class (the library, a link)", async () => {
  await openBob();
  await fireEvent.input(screen.getByRole("textbox", { name: "Email" }), { target: { value: "bob@new.example" } });
  const own = document.body.appendChild(document.createElement("dialog"));
  own.showModal();
  await fireEvent.keyDown(window, { key: "s", ctrlKey: true });
  await new Promise((r) => setTimeout(r, 50));
  expect(sent()).toEqual([]);
  own.close();
  await fireEvent.keyDown(window, { key: "s", ctrlKey: true });
  await vi.waitFor(() => expect(sent()).toHaveLength(1));
  own.remove();
});

test("someone else's users edit shows their Account box, not the publish box (C9)", async () => {
  render(Edit, { mode: "edit", slug: "users", id: "u2" });
  expect(((await screen.findByRole("textbox", { name: "Email" })) as HTMLInputElement).value).toBe("bob@example.com");
  expect(screen.queryByRole("heading", { name: "Publish" })).toBeNull();
  expect(screen.getByRole("heading", { name: "Account" })).toBeTruthy();
  expect(goto).not.toHaveBeenCalled();
});

test("opening your own id goes to Your account", async () => {
  render(Edit, { mode: "edit", slug: "users", id: "u1" });
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith(accountHref(), { replaceState: true }));
});

test("your own id, before the move to Your account, shows no role select", async () => {
  roles = [admin, author_];
  render(Edit, { mode: "edit", slug: "users", id: "u1" });
  // R2: your own role is text, as on Your account, never a choice.
  expect(await screen.findByText("Role: Admin")).toBeTruthy();
  expect(screen.queryByRole("combobox", { name: "Role" })).toBeNull();
});

test("Your account itself doesn't send you to Your account", async () => {
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  await screen.findByRole("textbox", { name: "Email" });
  expect(goto).not.toHaveBeenCalledWith(accountHref(), expect.anything());
});

// D8: deleted from the box, back to the list, which says so without an Undo (users have no Trash).
test("Delete user deletes Bob and goes back to the users list with the notice", async () => {
  await openBob();
  await fireEvent.click(await screen.findByRole("button", { name: "Delete user" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete Bob?" });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Delete Bob" }));
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith(listHref("users"), { state: { trashed: { slug: "users", id: "u2", title: "Bob" } } }));
  expect(fetchMock.mock.calls.some(([u, i]) => i?.method === "DELETE" && new URL(u, "https://cms.test").pathname === "/api/users/u2")).toBe(true);
});

test("Ctrl+S saves nothing while the delete dialog is open, so no PATCH races the DELETE", async () => {
  await openBob();
  await fireEvent.input(screen.getByRole("textbox", { name: "Email" }), { target: { value: "bob@new.example" } });
  await fireEvent.click(await screen.findByRole("button", { name: "Delete user" }));
  const dialog = await screen.findByRole("dialog", { name: "Delete Bob?" });
  const patched = () => fetchMock.mock.calls.filter(([, i]) => i?.method === "PATCH").length;
  await fireEvent.keyDown(window, { key: "s", ctrlKey: true });
  await new Promise((r) => setTimeout(r, 50));
  expect(patched()).toBe(0);
  // Once it's closed, Ctrl+S saves again.
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await fireEvent.keyDown(window, { key: "s", ctrlKey: true });
  await vi.waitFor(() => expect(patched()).toBe(1));
});

/** Bob's edit screen, open, as the Admin Ann. */
async function openBob() {
  roles = [author_, editor, reviewer];
  render(Edit, { mode: "edit", slug: "users", id: "u2" });
  return (await screen.findByRole("combobox", { name: "Role" })) as HTMLSelectElement;
}
const reads = (p: string) => fetchMock.mock.calls.filter(([u, init]) => (init?.method ?? "GET") === "GET" && new URL(u, "https://cms.test").pathname === p).length;

test("someone else's role goes in the one PATCH, and your own session isn't read again", async () => {
  const role = await openBob();
  await fireEvent.change(role, { target: { value: "editor" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  await vi.waitFor(() => expect(sent()).toEqual([{ role: "editor" }]));
  await vi.waitFor(() => expect(save().disabled).toBe(true));
  // Their role, not yours: nothing of yours to refresh.
  expect(reads("/api/auth/me")).toBe(0);
});

// D5 Stale: account keys live outside the form, so a stale answer compares them too.
test("a stale save with the role changed there sends nothing again and shows their role", async () => {
  const role = await openBob();
  await fireEvent.change(role, { target: { value: "editor" } });
  patches.push(problem(409, { title: "Conflict", code: "stale" }));
  bobRole = "reviewer";
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  await vi.waitFor(() => expect(document.querySelector(".banner")?.textContent).toContain("Someone changed this account while you had it open. Check it and save again."));
  expect(sent()).toHaveLength(1);
  expect(role.value).toBe("reviewer");
  expect(save().disabled).toBe(true);
});

test("a stale save with the account and name changed there shows their name too", async () => {
  const role = await openBob();
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  await fireEvent.change(role, { target: { value: "editor" } });
  patches.push(problem(409, { title: "Conflict", code: "stale" }));
  bobRole = "reviewer";
  bobName = "Robert";
  await fireEvent.click(screen.getByRole("button", { name: /^Save and/ }));
  await vi.waitFor(() => expect(document.querySelector(".banner")?.textContent).toContain("Someone changed this account while you had it open. Check it and save again."));
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("Robert");
  expect((screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement).value).toBe("Robert");
  // The password set stays, its note naming them as stored.
  expect(document.body.textContent).toContain(t("account.user.passwordNote", { name: "Robert" }));
  expect(role.value).toBe("reviewer");
});

test("a stale save with the account changed there keeps what's typed in the profile", async () => {
  const role = await openBob();
  const name = screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement;
  await fireEvent.input(name, { target: { value: "Bobby" } });
  await fireEvent.change(role, { target: { value: "editor" } });
  patches.push(problem(409, { title: "Conflict", code: "stale" }));
  bobRole = "reviewer";
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  await vi.waitFor(() => expect(document.querySelector(".banner")?.textContent).toContain("Someone changed this account while you had it open. Check it and save again."));
  expect(name.value).toBe("Bobby");
  expect(role.value).toBe("reviewer");
});

test("Add new user is in the header where the list offers it", async () => {
  await openBob();
  expect(screen.getByRole("link", { name: "Add new user" }).getAttribute("href")).toBe(docHref("users", "new"));
  cleanup();
  session.access = { ...access, collections: { users: { ...usersAccess, create: false } as unknown as Access["collections"][string] } };
  await openBob();
  expect(screen.queryByRole("link", { name: "Add new user" })).toBeNull();
});

test("a role deleted elsewhere is refused under the select and leaves it", async () => {
  patches.push(problem(422, { title: "Unprocessable", errors: [{ path: "role", message: "there's no role `reviewer`" }] }));
  const role = await openBob();
  const name = screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement;
  await fireEvent.input(name, { target: { value: "Bobby" } });
  await fireEvent.change(role, { target: { value: "reviewer" } });
  roles = [author_, editor];
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  await vi.waitFor(() => expect(document.getElementById(role.getAttribute("aria-describedby")?.split(" ").at(-1) ?? "")?.textContent).toBe("there's no role `reviewer`"));
  // The roles are read again: the gone one leaves the select, which goes back to theirs.
  await vi.waitFor(() => expect(reads("/api/admin/roles")).toBe(2));
  await vi.waitFor(() => expect([...role.options].map((o) => o.value)).toEqual(["author", "editor"]));
  expect(role.value).toBe("author");
  // What was typed in the profile stays, still to save.
  expect(name.value).toBe("Bobby");
  expect(save().disabled).toBe(false);
});

const taken = () => problem(409, { title: "Conflict", detail: "That email can't be used. Choose another.", code: "email_taken" });
const saidOf = (el: Element) => (el.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent);

test.each([
  ["alone", false],
  ["with a role change", true],
])("409 That email can't be used lands under Email, %s", async (_, withRole) => {
  patches.push(taken());
  const role = await openBob();
  const email = screen.getByRole("textbox", { name: "Email" });
  await fireEvent.input(email, { target: { value: "ann@example.com" } });
  if (withRole) await fireEvent.change(role, { target: { value: "editor" } });
  await fireEvent.click(screen.getByRole("button", { name: withRole ? "Save and change role" : "Save" }));
  await vi.waitFor(() => expect(email.getAttribute("aria-invalid")).toBe("true"));
  expect(saidOf(email)).toContain("That email can't be used. Choose another.");
  expect(sent()[0]).toEqual(withRole ? { email: "ann@example.com", role: "editor" } : { email: "ann@example.com" });
  // Said under the field and in the summary, not again in a banner.
  expect(document.querySelector(".banner")).toBeNull();
});

test("a 409 without the code is the server's sentence in the banner", async () => {
  patches.push(problem(409, { title: "Conflict", detail: "Another change to the same documents got in the way; try again." }));
  await openBob();
  const email = screen.getByRole("textbox", { name: "Email" });
  await fireEvent.input(email, { target: { value: "bob@new.example" } });
  await fireEvent.click(save());
  await vi.waitFor(() => expect(document.querySelector(".banner")?.textContent).toContain("Another change to the same documents got in the way; try again."));
  expect(email.getAttribute("aria-invalid")).toBeNull();
});

test("moving Bob off Admin asks on Save; Cancel sends nothing, Change role sends it", async () => {
  bobRole = "admin";
  roles = [admin, author_];
  render(Edit, { mode: "edit", slug: "users", id: "u2" });
  const role = (await screen.findByRole("combobox", { name: "Role" })) as HTMLSelectElement;
  await fireEvent.change(role, { target: { value: "author" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  const dialog = await screen.findByRole("dialog", { name: "Take Admin away from Bob?" });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(sent()).toEqual([]);
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Change role" }));
  await vi.waitFor(() => expect(sent()).toEqual([{ role: "author" }]));
});

test.each([
  ["someone else's", { id: "u2" }],
  ["your own, from the list", { id: "u1" }],
  ["your own, on Your account", { id: "u1", account: true }],
])("%s users edit offers no Move to Trash: a user's delete is for good (D8)", async (_, props) => {
  render(Edit, { mode: "edit", slug: "users", ...props });
  await screen.findByRole("textbox", { name: "Name" });
  expect(screen.queryByRole("button", { name: /Trash/ })).toBeNull();
});

test("typing in the box during a save stays, still to save", async () => {
  let answerNow: (r: Response) => void = () => {};
  patches.push(new Promise<Response>((resolve) => (answerNow = resolve)));
  const email = await changeEmail();
  await fireEvent.click(save());
  await vi.waitFor(() => expect(sent()).toHaveLength(1));
  await fireEvent.input(email, { target: { value: "ann@other.example" } });
  answerNow(answer({ id: "u1", name: "Ann", email: "ann@new.example", role: "author", updatedAt: "2026-12-02T00:00:00.000Z" }));
  // The sent password is cleared; the address typed since stays, and asks for it again.
  await vi.waitFor(() => expect((screen.getByLabelText(/^Current password/) as HTMLInputElement).value).toBe(""));
  expect(email.value).toBe("ann@other.example");
  expect(save().disabled).toBe(false);
});

test("on a users collection with drafts, the account keys go with the save", async () => {
  session.schemas = [{ ...users, schema: { ...users.schema, versions: { drafts: true } } }];
  await changeEmail();
  await fireEvent.click(save());
  await vi.waitFor(() => expect(sent()).toEqual([{ email: "ann@new.example", currentPassword: "hunter2-hunter2" }]));
});

test("retyping the current password takes away what was said of it", async () => {
  patches.push(problem(403, { detail: "Wrong.", code: "current_password" }));
  await changeEmail();
  await fireEvent.click(save());
  const field = screen.getByLabelText(/^Current password/);
  await vi.waitFor(() => expect(field.getAttribute("aria-invalid")).toBe("true"));
  await fireEvent.input(field, { target: { value: "hunter3-hunter3" } });
  expect(field.getAttribute("aria-invalid")).toBeNull();
  expect(field.getAttribute("aria-describedby")).toBeNull();
});

test("when the roles can't be read, the role shows as its slug", async () => {
  rolesFail = true;
  session.access = author;
  session.me = { ...ann, role: "author" };
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  expect(await screen.findByText("Role: author")).toBeTruthy();
});

test("the session read after an account save leaves the open form and its typing alone", async () => {
  let answerNow: (r: Response) => void = () => {};
  patches.push(new Promise<Response>((resolve) => (answerNow = resolve)));
  await changeEmail();
  const name = screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement;
  await fireEvent.click(save());
  await vi.waitFor(() => expect(sent()).toHaveLength(1));
  await fireEvent.input(name, { target: { value: "Ann Lee" } });
  answerNow(answer({ id: "u1", name: "Ann", email: "ann@new.example", role: "author", updatedAt: "2026-12-02T00:00:00.000Z" }));
  await vi.waitFor(() => expect(fetchMock.mock.calls.some(([u]) => String(u).endsWith("/api/access"))).toBe(true));
  await new Promise((r) => setTimeout(r, 20));
  // The same input, still holding what was typed, and still to save.
  expect(screen.getByRole("textbox", { name: "Name" })).toBe(name);
  expect(name.value).toBe("Ann Lee");
  expect(save().disabled).toBe(false);
});

test("C12: roles.ts comes with the Account box, never in the edit screen's own chunk", () => {
  expect(source).not.toMatch(/^\s*import\s*\{[^}]*\}\s*from\s*"#lib\/users\/roles\.ts"/m);
  expect(source).toMatch(/import type \{ Role \} from "#lib\/users\/roles\.ts"/);
});

test("C11: the account path loads no users.json, since it shows no users.* key", () => {
  // Only the D2 gate's NoUsers loads it, and the gate is never open on Your account (C8).
  expect(source).not.toMatch(/usersText/);
  expect(source).toMatch(/const denied = \$derived\(users && !account && !session\.access\?\.users\);/);
  expect(source).not.toMatch(/t\("users\./);
});

// D6: Add new user, with a temporary password; D7: a new one for someone else.
const viewer = { slug: "viewer", name: "Viewer", builtin: true, abilities: { content: "read", schemas: false, users: false } };
const posted = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "POST").map(([, init]) => JSON.parse(String(init!.body)) as Record<string, string>);
const GENERATED = /^[2-9a-km-z]{4}(-[2-9a-km-z]{4}){3}$/;
const holding = (secret: string) => screen.queryAllByRole("textbox").filter((i) => (i as HTMLInputElement).value === secret);

/** The Add new user screen, with Ann Lee's name and email typed. */
async function invite(email = "ann@example.com") {
  roles = [viewer, author_, editor];
  render(Edit, { mode: "create", slug: "users" });
  expect(await screen.findByRole("heading", { level: 1, name: "Add new user" })).toBeTruthy();
  await fireEvent.input(screen.getByRole("textbox", { name: "Name" }), { target: { value: "Ann Lee" } });
  await fireEvent.input(await screen.findByRole("textbox", { name: /^Email/ }), { target: { value: email } });
  return (screen.getByRole("textbox", { name: "Temporary password" }) as HTMLInputElement).value;
}

test("create posts email, role and password once and clears the password", async () => {
  // The server stores the address lowercased; the banner says it as stored.
  posts.push(answer({ id: "u9", name: "Ann Lee", email: "ann@example.com", role: "viewer", updatedAt: "2026-12-02T00:00:00.000Z" }));
  const password = await invite("Ann@Example.com");
  expect(password).toMatch(GENERATED);
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(posted()).toEqual([{ name: "Ann Lee", email: "Ann@Example.com", role: "viewer", password }]);
  // C13: who was invited goes to the new screen; the password never does.
  const [to, opts] = vi.mocked(goto).mock.calls[0]!;
  expect(to).toBe(docHref("users", "u9"));
  expect(opts?.state).toEqual({ invited: { name: "Ann Lee", email: "ann@example.com" }, created: true });
  expect(JSON.stringify(opts)).not.toContain(password);
  await vi.waitFor(() => expect(holding(password)).toEqual([]));
});

test("Create user sends once on a double click", async () => {
  await invite();
  const create = screen.getByRole("button", { name: "Create user" });
  await Promise.all([fireEvent.click(create), fireEvent.click(create)]);
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(posted()).toHaveLength(1);
});

test("a taken email on create lands under Email, and the password stays to try again", async () => {
  posts.push(problem(409, { title: "Conflict", detail: "That email can't be used. Choose another.", code: "email_taken" }));
  const password = await invite();
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  const email = screen.getByRole("textbox", { name: /^Email/ });
  await vi.waitFor(() => expect(email.getAttribute("aria-invalid")).toBe("true"));
  expect(saidOf(email)).toContain("There's already an account with this email.");
  expect(holding(password)).toHaveLength(1);
  expect(goto).not.toHaveBeenCalled();
});

test("a password the client check refuses is said under it and nothing is sent", async () => {
  await invite();
  const field = screen.getByRole("textbox", { name: "Temporary password" });
  await fireEvent.input(field, { target: { value: "short" } });
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect(field.getAttribute("aria-invalid")).toBe("true"));
  expect(saidOf(field)).toContain("A password needs at least 12 characters.");
  expect(posted()).toEqual([]);
});

test("the new user's screen says they can sign in now", async () => {
  page.state = { created: true, invited: { name: "Ann Lee", email: "ann@example.com" } };
  render(Edit, { mode: "edit", slug: "users", id: "u2" });
  // Shown in a banner, and read out.
  await vi.waitFor(() => expect(document.querySelector(".banner.info")?.textContent?.trim()).toBe("Ann Lee can sign in now with ann@example.com."));
  await vi.waitFor(() => expect(screen.getAllByRole("status").map((s) => s.textContent)).toContain("Ann Lee can sign in now with ann@example.com."));
});

test("a new password for Bob goes in the PATCH and leaves no trace on screen", async () => {
  patches.push(answer({ id: "u2", name: "Bob", email: "bob@example.com", role: "author", updatedAt: "2026-12-02T00:00:00.000Z" }));
  await openBob();
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  const password = (screen.getByRole("textbox", { name: "Temporary password" }) as HTMLInputElement).value;
  await fireEvent.click(screen.getByRole("button", { name: "Save and set password" }));
  await vi.waitFor(() => expect(sent()).toEqual([{ password }]));
  // Shown in a banner, and read out.
  await vi.waitFor(() => expect(document.querySelector(".banner.info")?.textContent?.trim()).toBe("New password set. Bob has been signed out everywhere."));
  await vi.waitFor(() => expect(screen.getAllByRole("status").map((s) => s.textContent)).toContain("New password set. Bob has been signed out everywhere."));
  expect(holding(password)).toEqual([]);
  expect(screen.getByRole("button", { name: "Set a new password" })).toBeTruthy();
});

test("a password the same as the new email is refused before sending", async () => {
  await openBob();
  await fireEvent.input(screen.getByRole("textbox", { name: "Email" }), { target: { value: "bob@new.example" } });
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  const field = screen.getByRole("textbox", { name: "Temporary password" });
  await fireEvent.input(field, { target: { value: "BOB@new.example" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save and set password" }));
  await vi.waitFor(() => expect(saidOf(field)).toContain("A password can't be the account's email."));
  expect(sent()).toEqual([]);
});

// A write carrying a password, held for re-sign-in, is never sent once its screen has gone.
const releaseHeld = async () => {
  signedOut = false;
  expect(await reSignIn("ann@example.com", "pw")).toBe("same");
  await new Promise((r) => setTimeout(r, 20));
};
const posts_ = () => fetchMock.mock.calls.filter(([u, init]) => init?.method === "POST" && new URL(u, "https://cms.test").pathname === "/api/users").length;

test("a held create is aborted when you leave", async () => {
  posts.push(problem(401, { title: "Unauthorized" }));
  signedOut = true;
  await invite();
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect(session.expired).toBe(true));
  cleanup();
  await releaseHeld();
  expect(posts_()).toBe(1);
  expect(goto).not.toHaveBeenCalled();
});

test("a held new password is aborted when you leave", async () => {
  patches.push(problem(401, { title: "Unauthorized" }));
  await openBob();
  signedOut = true;
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  await fireEvent.click(screen.getByRole("button", { name: "Save and set password" }));
  await vi.waitFor(() => expect(session.expired).toBe(true));
  cleanup();
  await releaseHeld();
  expect(sent()).toHaveLength(1);
});

test("leaving while a new password is on its way asks first", async () => {
  let answerNow: (r: Response) => void = () => {};
  patches.push(new Promise<Response>((resolve) => (answerNow = resolve)));
  await openBob();
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  await fireEvent.click(screen.getByRole("button", { name: "Save and set password" }));
  await vi.waitFor(() => expect(sent()).toHaveLength(1));
  const ask = vi.fn(() => false);
  vi.stubGlobal("confirm", ask);
  const cancel = vi.fn();
  vi.mocked(beforeNavigate).mock.calls.at(-1)![0]({ type: "link", to: { url: new URL("https://cms.test/admin/") }, cancel } as never);
  expect(ask).toHaveBeenCalled();
  expect(cancel).toHaveBeenCalled();
  answerNow(answer({ id: "u2", name: "Bob", email: "bob@example.com", role: "author", updatedAt: "2026-12-02T00:00:00.000Z" }));
});

test("an unsaved role change asks before What each role can do leaves the form", async () => {
  const role = await openBob();
  await fireEvent.change(role, { target: { value: "editor" } });
  const href = screen.getByRole("link", { name: "What each role can do" }).getAttribute("href")!;
  const ask = vi.fn(() => false);
  vi.stubGlobal("confirm", ask);
  const cancel = vi.fn();
  vi.mocked(beforeNavigate).mock.calls.at(-1)![0]({ type: "link", to: { url: new URL(href, "https://cms.test") }, cancel } as never);
  expect(ask).toHaveBeenCalledWith("Leave without saving? Your changes will be lost.");
  expect(cancel).toHaveBeenCalled();
});

test("a box gone with the take-Admin confirm open leaves Save working", async () => {
  bobRole = "admin";
  roles = [admin, author_];
  const { rerender } = render(Edit, { mode: "edit", slug: "users", id: "u2" });
  await fireEvent.change(await screen.findByRole("combobox", { name: "Role" }), { target: { value: "author" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save and change role" }));
  await screen.findByRole("dialog", { name: "Take Admin away from Bob?" });
  // Another user opens under it (Back, say): the box and its question go.
  await rerender({ mode: "edit", slug: "users", id: "u1", account: true });
  const name = (await screen.findByRole("textbox", { name: "Name" })) as HTMLInputElement;
  await vi.waitFor(() => expect(name.value).toBe("Ann"));
  await fireEvent.input(name, { target: { value: "Ann Lee" } });
  await fireEvent.click(save());
  await vi.waitFor(() => expect(sent()).toEqual([{ name: "Ann Lee" }]));
});

test("a create whose answer never came says they may have been added, and a retry's 409 says why", async () => {
  posts.push(Promise.reject(new TypeError("Failed to fetch")), taken());
  await invite();
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect(document.querySelector(".banner")?.textContent).toContain("They may have been added anyway. Check the Users list before you try again"));
  expect(goto).not.toHaveBeenCalled();
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  const email = screen.getByRole("textbox", { name: /^Email/ });
  await vi.waitFor(() => expect(saidOf(email)).toContain("There's an account with this email now, maybe the one you just added. Check the Users list: if it's theirs, set a new password on their screen."));
});

test("an email edited after a lost create makes a 409 plain email taken again", async () => {
  posts.push(Promise.reject(new TypeError("Failed to fetch")), taken());
  await invite();
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect(document.querySelector(".banner")?.textContent).toContain("They may have been added anyway."));
  const email = screen.getByRole("textbox", { name: /^Email/ });
  await fireEvent.input(email, { target: { value: "ann.lee@example.com" } });
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect(saidOf(email)).toContain("There's already an account with this email."));
});

test("a role deleted elsewhere during create goes back to Viewer", async () => {
  posts.push(problem(422, { title: "Unprocessable", errors: [{ path: "role", message: "there's no role `reviewer`" }] }));
  roles = [viewer, author_, editor, reviewer];
  render(Edit, { mode: "create", slug: "users" });
  await fireEvent.input(await screen.findByRole("textbox", { name: "Name" }), { target: { value: "Ann Lee" } });
  await fireEvent.input(await screen.findByRole("textbox", { name: /^Email/ }), { target: { value: "ann@example.com" } });
  const role = screen.getByRole("combobox", { name: "Role" }) as HTMLSelectElement;
  await fireEvent.change(role, { target: { value: "reviewer" } });
  roles = [viewer, author_, editor];
  await fireEvent.click(screen.getByRole("button", { name: "Create user" }));
  await vi.waitFor(() => expect([...role.options].map((o) => o.value)).toEqual(["viewer", "author", "editor"]));
  expect(role.value).toBe("viewer");
});

test("a held new password is aborted when another user opens in its place", async () => {
  // Refused and held; sent again, Bob's answer would land in Ann's box.
  patches.push(problem(401, { title: "Unauthorized" }), answer({ id: "u2", name: "Bob", email: "bob@example.com", role: "author", updatedAt: "2026-12-02T00:00:00.000Z" }));
  roles = [author_, editor, reviewer];
  const { rerender } = render(Edit, { mode: "edit", slug: "users", id: "u2" });
  await screen.findByRole("combobox", { name: "Role" });
  signedOut = true;
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  await fireEvent.click(screen.getByRole("button", { name: "Save and set password" }));
  await vi.waitFor(() => expect(session.expired).toBe(true));
  // Back to Ann, on the same mounted screen.
  await rerender({ mode: "edit", slug: "users", id: "u1", account: true });
  const email = () => (screen.getByRole("textbox", { name: "Email" }) as HTMLInputElement).value;
  await vi.waitFor(() => expect(email()).toBe("ann@example.com"));
  await releaseHeld();
  expect(sent()).toHaveLength(1);
  expect(email()).toBe("ann@example.com");
  expect((screen.getByRole("textbox", { name: "Name" }) as HTMLInputElement).value).toBe("Ann");
});
