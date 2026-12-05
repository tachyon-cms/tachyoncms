// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import ReSignIn from "./ReSignIn.svelte";

const fetchMock = vi.fn<typeof fetch>();
const answer = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Object.assign(session, { me: { id: "u1", email: "ann@example.com", role: "admin" }, expired: true, otherUser: "" });
});
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

test("the email is the current user's and can't be changed", () => {
  render(ReSignIn);
  const email = screen.getByLabelText<HTMLInputElement>("Email");
  expect(email.value).toBe("ann@example.com");
  expect(email.readOnly).toBe(true);
  expect(screen.getByRole("dialog").getAttribute("aria-labelledby")).toBeTruthy();
});

test("another user signing in is said, with a reload", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(200, { user: {} }))
    .mockResolvedValueOnce(answer(200, { id: "u2", email: "bob@example.com", role: "editor", name: "Bob" }));
  render(ReSignIn);
  await fireEvent.input(screen.getByLabelText("Password"), { target: { value: "pw" } });
  await fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() =>
    expect(screen.getByRole("alert").textContent).toContain("You're now signed in as Bob; your unsaved changes weren't saved."),
  );
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Reload" }));
  expect(session.me?.id).toBe("u1");
});

test("a wrong password keeps the dialog up with the server's words", async () => {
  fetchMock.mockResolvedValueOnce(answer(401, { title: "Unauthorized", detail: "Email or password is wrong." }));
  render(ReSignIn);
  await fireEvent.input(screen.getByLabelText("Password"), { target: { value: "nope" } });
  await fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Email or password is wrong."));
  expect(document.activeElement).toBe(screen.getByLabelText("Password"));
  expect(session.expired).toBe(true);
});

test("the dialog opens on the password", () => {
  render(ReSignIn);
  expect(screen.getByLabelText("Password").hasAttribute("autofocus")).toBe(true);
});
