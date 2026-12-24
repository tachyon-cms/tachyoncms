// @vitest-environment jsdom
// The Account box in account mode (D14): your own email and role beside your profile.
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, expect, test, vi } from "vitest";
import { type Access, session } from "#lib/session.svelte.ts";
import type { Role } from "./roles.ts";
import type { AccountChanges } from "./users.ts";
import AccountBox from "./AccountBox.svelte";

afterEach(cleanup);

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
  });
}
/** The texts an element's aria-describedby points at. */
const described = (el: Element | null) => (el?.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent?.trim());
const email = () => screen.getByRole("textbox", { name: "Email" }) as HTMLInputElement;
const current = () => screen.queryByLabelText(/^Current password/) as HTMLInputElement | null;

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
  const wrong = "That password isn't right, or there have been too many tries. Wait a few minutes and try again.";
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
