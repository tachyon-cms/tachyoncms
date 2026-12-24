// @vitest-environment jsdom
// The Account box in account mode (D14): your own email and role beside your profile; and for
// someone else (D5): their email and role, within what you may give (D9).
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, expect, test, vi } from "vitest";
import { type Access, session } from "#lib/session.svelte.ts";
import type { Role } from "./roles.ts";
import { type AccountChanges, usersText } from "./users.ts";
import AccountBox from "./AccountBox.svelte";

afterEach(cleanup);
// users.json's chunk can fail to load once (a dropped connection, say), then load.
let textFails = 0;
vi.mock("#lib/i18n/users.json", async (original) => {
  if (textFails > 0) {
    textFails--;
    throw new TypeError("Failed to fetch dynamically imported module");
  }
  return original();
});
// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

const abilities = { content: "all", schemas: true, users: true } as const;
const roles = (admins: number): Role[] => [
  { slug: "admin", name: "Admin", builtin: true, abilities, holders: admins },
  { slug: "author", name: "Author", builtin: true, abilities: { content: "own", schemas: false, users: false } },
];
const as = (users: boolean) => {
  session.access = { collections: {}, globals: {}, schemas: false, users } as Access;
};

function box(role: string, opts: { errors?: Map<string, string[]>; problem?: { text: string }; admins?: number; changes?: AccountChanges; roles?: Role[]; readOnly?: boolean } = {}) {
  session.me = { id: "u1", email: "ann@example.com", role };
  return render(AccountBox, {
    loaded: { email: "ann@example.com", role },
    roles: opts.roles ?? roles(opts.admins ?? 2),
    readOnly: opts.readOnly ?? false,
    saving: false,
    disabled: false,
    status: "",
    errors: opts.errors ?? new Map(),
    problem: opts.problem,
    changes: opts.changes ?? {},
    onedit: vi.fn(),
    self: true,
    name: "Ann",
  });
}
/** The texts an element's aria-describedby points at. */
const described = (el: Element | null) => (el?.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent?.trim());
const email = () => screen.getByRole("textbox", { name: "Email" }) as HTMLInputElement;
const current = () => screen.queryByLabelText(/^Current password/) as HTMLInputElement | null;

// First in the file: once users.json has loaded, it's kept and can't fail again.
test("Delete user's words failing to load says so, and Try again brings Delete user", async () => {
  textFails = 1;
  bob("author");
  const group = screen.getByRole("group", { name: "Account" });
  const alert = await within(group).findByRole("alert");
  expect(del()).toBeNull();
  await fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
  expect(await screen.findByRole("button", { name: "Delete user" })).toBeTruthy();
  expect(within(group).queryByRole("alert")).toBeNull();
});

test("changing the email reveals Current password for a non-manager", async () => {
  as(false);
  box("author");
  expect(email().value).toBe("ann@example.com");
  expect(current()).toBeNull();
  await fireEvent.input(email(), { target: { value: "ann@new.example" } });
  expect(current()?.getAttribute("autocomplete")).toBe("current-password");
  expect(current()?.required).toBe(true);
  expect(described(email())).toContain("When you save, your other sessions end and your share links stop working.");
  // Changed back: nothing to confirm.
  await fireEvent.input(email(), { target: { value: " Ann@Example.com" } });
  expect(current()).toBeNull();
});

test("a manager isn't asked for the current password", async () => {
  as(true);
  box("admin");
  await fireEvent.input(email(), { target: { value: "ann@new.example" } });
  expect(current()).toBeNull();
  expect(screen.getByText("When you save, your other sessions end and your share links stop working.")).toBeTruthy();
});

test("the role is text, never a select", () => {
  as(false);
  box("author");
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.getByText("Role: Author")).toBeTruthy();
  expect(screen.getByText("Only an Admin can change your role.")).toBeTruthy();
  // Your own box has no Trash and no delete.
  expect(screen.queryByRole("button", { name: /trash|delete/i })).toBeNull();
});

test("an only Admin is told why they can't stop being one", () => {
  as(true);
  box("admin", { admins: 1 });
  expect(screen.getByText("You're the only Admin. Make someone else an Admin before you can stop being one.")).toBeTruthy();
  cleanup();
  box("admin", { admins: 2 });
  expect(screen.getByText("Another Admin can change your role on the Users screen.")).toBeTruthy();
});

test("a 403 coded current_password lands under the field", () => {
  as(false);
  const wrong = "That password isn't right, or there have been too many tries. After too many, you're locked out for 15 minutes, or however long this server is set to.";
  box("author", { changes: { email: "ann@new.example", currentPassword: "nope" }, errors: new Map([["currentPassword", [wrong]]]) });
  expect(described(current())).toContain(wrong);
  expect(current()?.getAttribute("aria-invalid")).toBe("true");
});

test("a 403 without the code shows the server's sentence", () => {
  as(false);
  box("author", { problem: { text: "You can't change this account." } });
  expect(screen.getByText("You can't change this account.")).toBeTruthy();
  expect(screen.queryByText(/That password isn't right/)).toBeNull();
});

test("without the roles list an Admin gets neither Admin sentence, and the role is its slug", () => {
  as(true);
  box("admin", { roles: [] });
  expect(screen.getByText("Role: admin")).toBeTruthy();
  expect(screen.queryByText(/only Admin|Another Admin/)).toBeNull();
});

test("a read-only box shows the email as text, with no input and no Save", () => {
  as(false);
  box("author", { readOnly: true });
  expect(screen.getByText("Email: ann@example.com")).toBeTruthy();
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
});

test("an email changed back drops the current password, so it can't come back prefilled", async () => {
  as(false);
  box("author");
  await fireEvent.input(email(), { target: { value: "ann@new.example" } });
  await fireEvent.input(current()!, { target: { value: "hunter2-hunter2" } });
  await fireEvent.input(email(), { target: { value: "ann@example.com" } });
  expect(current()).toBeNull();
  await fireEvent.input(email(), { target: { value: "ann@new.example" } });
  expect(current()?.value).toBe("");
});

test("the role follows the session after a role change (D19), not what was loaded", async () => {
  as(true);
  box("author");
  expect(screen.getByText("Role: Author")).toBeTruthy();
  session.me = { id: "u1", email: "ann@example.com", role: "admin" };
  await tick();
  expect(screen.getByText("Role: Admin")).toBeTruthy();
  expect(screen.getByText("Another Admin can change your role on the Users screen.")).toBeTruthy();
});

// Someone else's box (D5): Bob, seen by `me`.
const manager = { content: "all", schemas: false, users: true } as const;
const editor: Role = { slug: "editor", name: "Editor", builtin: true, abilities: { content: "all", schemas: false, users: false } };
const viewer: Role = { slug: "viewer", name: "Viewer", builtin: true, abilities: { content: "read", schemas: false, users: false } };
const others = (admins: number): Role[] => [...roles(admins), editor, viewer];
function bob(role: string, opts: { me?: { role: string; abilities: typeof abilities | typeof manager }; admins?: number; changes?: AccountChanges; errors?: Map<string, string[]>; ondeleted?: () => void } = {}) {
  const me = opts.me ?? { role: "admin", abilities };
  session.me = { id: "u1", email: "ann@example.com", ...me };
  as(true);
  return render(AccountBox, {
    loaded: { email: "bob@example.com", role },
    roles: others(opts.admins ?? 2),
    readOnly: false,
    saving: false,
    disabled: false,
    status: "",
    errors: opts.errors ?? new Map(),
    changes: opts.changes ?? {},
    onedit: vi.fn(),
    self: false,
    name: "Bob",
    deletable: { id: "u2", ondeleted: opts.ondeleted ?? vi.fn() },
  });
}
const del = () => screen.queryByRole("button", { name: "Delete user" });
const select = () => screen.getByRole("combobox", { name: "Role" }) as HTMLSelectElement;

test("an email change notes what it ends", async () => {
  bob("author");
  expect(email().value).toBe("bob@example.com");
  await fireEvent.input(email(), { target: { value: "bob@new.example" } });
  expect(described(email())).toContain("When you save, Bob is signed out everywhere and their share links stop working. They sign in with the new address.");
  // A manager changing someone else's email isn't asked for a password.
  expect(current()).toBeNull();
});

test("a role change notes the next click", async () => {
  bob("author");
  expect(select().value).toBe("author");
  expect(screen.queryByText(/next click/)).toBeNull();
  await fireEvent.change(select(), { target: { value: "editor" } });
  expect(described(select())).toContain("Bob's next click uses the new role. Share links they made stop working.");
  // The chosen role's abilities in words, once roles.json is in.
  await vi.waitFor(() => expect(described(select())).toContain("Writes and publishes any content"));
  // D5: under the words, where every role is set out.
  expect(screen.getByRole("link", { name: "What each role can do" }).getAttribute("href")).toBe("/admin/settings/roles/");
});

test("roles beyond a manager are disabled with a reason", () => {
  bob("author", { me: { role: "manager", abilities: manager } });
  const option = (name: RegExp) => within(select()).getByRole("option", { name }) as HTMLOptionElement;
  expect(option(/^Author/).disabled).toBe(false);
  expect(option(/^Editor/).disabled).toBe(false);
  expect(option(/^Admin/).disabled).toBe(true);
  expect(option(/^Admin/).textContent).toContain("Only an Admin can give this role.");
  expect(option(/^Author/).textContent).not.toContain("Only an Admin");
});

test("an out-of-reach account is read-only", async () => {
  await usersText();
  bob("admin", { me: { role: "manager", abilities: manager } });
  await tick();
  expect(screen.getByText("Email: bob@example.com")).toBeTruthy();
  expect(screen.getByText("Role: Admin")).toBeTruthy();
  expect(screen.getByText("Only an Admin can change this account.")).toBeTruthy();
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(screen.queryByRole("combobox")).toBeNull();
  // D9: an account out of reach has no Delete.
  expect(del()).toBeNull();
});

test("an account moving out of reach (D19) drops what was changed in its box", async () => {
  bob("admin", { changes: { role: "author" } });
  expect(screen.getByRole("button", { name: "Save and change role" })).toBeTruthy();
  session.me = { id: "u1", email: "ann@example.com", role: "manager", abilities: manager };
  await tick();
  expect(screen.getByText("Only an Admin can change this account.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Save" })).toBeTruthy();
});

test("the only Admin's role select is disabled, with why, and they have no Delete", async () => {
  // Delete user waits for the dialog's words, so each check here comes after them.
  await usersText();
  bob("admin", { admins: 1 });
  await tick();
  expect(select().disabled).toBe(true);
  expect(described(select())).toContain("Bob is the only Admin. Make someone else an Admin first.");
  expect(del()).toBeNull();
  cleanup();
  bob("admin", { admins: 2 });
  await tick();
  expect(select().disabled).toBe(false);
  expect(screen.queryByText(/only Admin/)).toBeNull();
  expect(del()).toBeTruthy();
});

// D8: the box's Delete user opens the list's dialog, about this one account.
test("Delete user asks first, and Cancel gives focus back to it", async () => {
  await usersText();
  const ondeleted = vi.fn();
  bob("author", { ondeleted });
  await tick();
  const button = del()!;
  await fireEvent.click(button);
  const dialog = await screen.findByRole("dialog", { name: "Delete Bob?" });
  expect(within(dialog).getByText(/bob@example\.com is free again/)).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.activeElement).toBe(button);
  expect(ondeleted).not.toHaveBeenCalled();
});

test("without the roles list, an Admin has no Delete: they might be the last one", async () => {
  await usersText();
  session.me = { id: "u1", email: "ann@example.com", role: "admin", abilities };
  const props = { roles: [], readOnly: false, saving: false, disabled: false, status: "", errors: new Map(), changes: {}, onedit: vi.fn(), self: false, name: "Bob", deletable: { id: "u2", ondeleted: vi.fn() } };
  render(AccountBox, { ...props, loaded: { email: "bob@example.com", role: "admin" } });
  await tick();
  expect(del()).toBeNull();
  cleanup();
  render(AccountBox, { ...props, loaded: { email: "bob@example.com", role: "author" } });
  await tick();
  expect(del()).toBeTruthy();
});

test("Delete user isn't offered on your own box, a new account, or without the right to delete", async () => {
  await usersText();
  as(true);
  box("author");
  await tick();
  expect(del()).toBeNull();
  cleanup();
  render(AccountBox, { loaded: null, roles: others(2), readOnly: false, saving: false, disabled: false, status: "", errors: new Map(), changes: {}, onedit: vi.fn(), self: false, name: "", deletable: { id: "u9", ondeleted: vi.fn() } });
  await tick();
  expect(del()).toBeNull();
  cleanup();
  session.me = { id: "u1", email: "ann@example.com", role: "admin", abilities };
  render(AccountBox, { loaded: { email: "bob@example.com", role: "author" }, roles: others(2), readOnly: false, saving: false, disabled: false, status: "", errors: new Map(), changes: {}, onedit: vi.fn(), self: false, name: "Bob" });
  await tick();
  expect(screen.getByRole("combobox", { name: "Role" })).toBeTruthy();
  expect(del()).toBeNull();
});

test("a role error lands under the select", () => {
  bob("author", { errors: new Map([["role", ["there's no role `reviewer`"]]]) });
  expect(described(select())).toContain("there's no role `reviewer`");
  expect(select().getAttribute("aria-invalid")).toBe("true");
});

// N6: D5's confirm, asked on Save when someone moves off Admin.
test("moving someone off Admin asks first, and Cancel keeps them one", async () => {
  const { component } = bob("admin", { changes: { role: "author" } });
  const box = component as unknown as { confirmed: (opener?: HTMLElement) => Promise<boolean> };
  let asked = box.confirmed();
  const dialog = await screen.findByRole("dialog", { name: "Take Admin away from Bob?" });
  expect(within(dialog).getByText("They can no longer manage people or content types.")).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(await asked).toBe(false);
  expect(screen.queryByRole("dialog")).toBeNull();
  asked = box.confirmed();
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Change role" }));
  expect(await asked).toBe(true);
});

test("no confirm when nobody moves off Admin", async () => {
  const { component } = bob("author", { changes: { role: "editor" } });
  expect(await (component as unknown as { confirmed: () => Promise<boolean> }).confirmed()).toBe(true);
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("Save names a role change, the costliest one here (D5)", async () => {
  bob("author");
  expect(screen.getByRole("button", { name: "Save" })).toBeTruthy();
  await fireEvent.change(select(), { target: { value: "editor" } });
  expect(screen.getByRole("button", { name: "Save and change role" })).toBeTruthy();
  await fireEvent.input(email(), { target: { value: "bob@new.example" } });
  expect(screen.getByRole("button", { name: "Save and change role" })).toBeTruthy();
  await fireEvent.change(select(), { target: { value: "author" } });
  expect(screen.getByRole("button", { name: "Save" })).toBeTruthy();
});

// D6 and D7: a temporary password, made here and shown once, for someone else's account.
const temporary = () => screen.getByRole("textbox", { name: "Temporary password" }) as HTMLInputElement;
const GENERATED = /^[2-9a-km-z]{4}(-[2-9a-km-z]{4}){3}$/;
function invite(opts: { changes?: AccountChanges; errors?: Map<string, string[]>; roles?: Role[] } = {}) {
  session.me = { id: "u1", email: "ann@example.com", role: "admin", abilities };
  as(true);
  const onedit = vi.fn();
  return {
    onedit,
    ...render(AccountBox, { loaded: null, roles: opts.roles ?? others(2), readOnly: false, saving: false, disabled: false, status: "", errors: opts.errors ?? new Map(), changes: opts.changes ?? {}, onedit, self: false, name: "Add new user" }),
  };
}

test("create prefills a generated password in a plain text input", async () => {
  invite();
  // T1: a text input the browser won't offer to save as the Admin's own login.
  expect(temporary().type).toBe("text");
  expect(temporary().getAttribute("autocomplete")).toBe("off");
  expect(temporary().getAttribute("spellcheck")).toBe("false");
  expect(temporary().value).toMatch(GENERATED);
  expect((screen.getByRole("textbox", { name: /^Email/ }) as HTMLInputElement).value).toBe("");
  expect((screen.getByRole("textbox", { name: /^Email/ }) as HTMLInputElement).required).toBe(true);
  expect(screen.getByText("TachyonCMS can't send email yet. Send them this address and password yourself, and ask them to change it on Your account.")).toBeTruthy();
  // Viewer, the server's default and the least it can give; nothing about a change of role.
  expect(select().value).toBe("viewer");
  expect(screen.queryByText(/next click|signed out/)).toBeNull();
  expect(screen.getByRole("button", { name: "Create user" })).toBeTruthy();
  const first = temporary().value;
  await fireEvent.click(screen.getByRole("button", { name: "Make another" }));
  expect(temporary().value).toMatch(GENERATED);
  expect(temporary().value).not.toBe(first);
  // Said, never read out.
  const statuses = () => screen.getAllByRole("status").map((s) => s.textContent ?? "");
  await vi.waitFor(() => expect(statuses()).toContain("A new password is in the box."));
  expect(statuses().some((s) => s.includes(temporary().value))).toBe(false);
});

test("Copy copies the password and says so once", async () => {
  const writeText = vi.fn(async () => {});
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  invite();
  await fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  expect(writeText).toHaveBeenCalledWith(temporary().value);
  await vi.waitFor(() => expect(screen.getAllByRole("status").map((s) => s.textContent)).toContain("Copied"));
  // Refused: the password is selected for copying by hand, and the field says why.
  writeText.mockRejectedValueOnce(new Error("denied"));
  await fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  await vi.waitFor(() => expect(document.activeElement).toBe(temporary()));
  expect(described(temporary())).toContain("Your browser didn't allow the copy. It's selected in the box: copy it with Ctrl+C (⌘C on a Mac).");
  // "Copied" was of the last password, not the next.
  await fireEvent.click(screen.getByRole("button", { name: "Copy" }));
  await vi.waitFor(() => expect(screen.getAllByRole("status").map((s) => s.textContent)).toContain("Copied"));
  await fireEvent.click(screen.getByRole("button", { name: "Make another" }));
  expect(screen.getAllByRole("status").map((s) => s.textContent)).not.toContain("Copied");
});

test("Set a new password warns what it ends", async () => {
  bob("author");
  expect(screen.queryByRole("textbox", { name: "Temporary password" })).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "Set a new password" }));
  expect(temporary().value).toMatch(GENERATED);
  expect(temporary().getAttribute("autocomplete")).toBe("off");
  expect(document.activeElement).toBe(temporary());
  expect(described(temporary())).toContain(
    "When you save, Bob is signed out everywhere, their API keys stop working, and every preview and share link they made ends. Send them the new password yourself.",
  );
  // D5: the costliest change names Save, above a role change.
  await fireEvent.change(select(), { target: { value: "editor" } });
  expect(screen.getByRole("button", { name: "Save and set password" })).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "Don't change it" }));
  expect(screen.queryByRole("textbox", { name: "Temporary password" })).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Set a new password" }));
  expect(screen.getByRole("button", { name: "Save and change role" })).toBeTruthy();
});

test("your own box offers no temporary password", () => {
  as(true);
  box("admin");
  expect(screen.queryByRole("button", { name: "Set a new password" })).toBeNull();
  expect(screen.queryByRole("textbox", { name: "Temporary password" })).toBeNull();
});

test("a breached password lands under it with Make another", async () => {
  const breached = "That password has appeared in a data breach. Choose another.";
  const { onedit } = invite({ changes: { role: "viewer", password: "hunter2-hunter2" }, errors: new Map([["password", [breached]]]) });
  expect(temporary().value).toBe("hunter2-hunter2");
  expect(described(temporary())).toContain(breached);
  expect(temporary().getAttribute("aria-invalid")).toBe("true");
  await fireEvent.click(screen.getByRole("button", { name: "Make another" }));
  expect(temporary().value).toMatch(GENERATED);
  expect(onedit).toHaveBeenCalledWith("password");
});

test("the password is checked against the new email when both change", async () => {
  await usersText();
  const { component } = bob("author", { changes: { email: "bob@new.example", password: "bob@new.example" } });
  const problems = (component as unknown as { problems: () => { path: string; message: string }[] }).problems;
  await vi.waitFor(() => expect(problems()).toEqual([{ path: "password", message: "A password can't be the account's email." }]));
});

test("without the roles list a new account's role is said as its slug", () => {
  invite({ roles: [] });
  expect(screen.getByText("Role: viewer")).toBeTruthy();
});

test("a save that dropped focus with its disabled button gives it to the box's heading", async () => {
  const { rerender } = box("admin");
  const save = within(screen.getByRole("group", { name: "Account" })).getAllByRole("button").at(-1)!;
  save.focus();
  await rerender({ saving: true, disabled: true });
  save.blur();
  await rerender({ saving: false, disabled: true });
  expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Account" }));
});
