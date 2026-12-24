// @vitest-environment jsdom
import { afterEach, beforeEach, expect, test, vi } from "vitest";

let session: typeof import("#lib/session.svelte.ts").session;
let { cleanup, fireEvent, render, screen } = await import("@testing-library/svelte");
let ReSignIn: typeof import("./ReSignIn.svelte").default;

const fetchMock = vi.fn<typeof fetch>();
const answer = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });

beforeEach(async () => {
  // A switched tab stays switched until it reloads, so each test loads afresh.
  vi.resetModules();
  // Svelte and the testing library load afresh with it, so they share one runtime.
  ({ cleanup, fireEvent, render, screen } = await import("@testing-library/svelte"));
  ({ session } = await import("#lib/session.svelte.ts"));
  ({ default: ReSignIn } = await import("./ReSignIn.svelte"));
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
  cleanup(); // the automatic one belongs to the first copy of the library
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

test("the email starts as the current user's, and can be changed", () => {
  render(ReSignIn);
  const email = screen.getByLabelText<HTMLInputElement>("Email");
  expect(email.value).toBe("ann@example.com");
  expect(email.readOnly).toBe(false);
  expect(email.autocomplete).toBe("username");
  expect(document.getElementById(email.getAttribute("aria-describedby") ?? "")?.textContent).toBe("Changed your email? Use the new one.");
  expect(screen.getByRole("dialog").getAttribute("aria-labelledby")).toBeTruthy();
});

test("an email changed in another session signs back in with the new one", async () => {
  const moved = { id: "u1", email: "ann@new.example", role: "admin" };
  fetchMock.mockResolvedValueOnce(answer(200, { user: moved })).mockResolvedValueOnce(answer(200, moved));
  render(ReSignIn);
  await fireEvent.input(screen.getByLabelText("Email"), { target: { value: "ann@new.example" } });
  await fireEvent.input(screen.getByLabelText("Password"), { target: { value: "pw" } });
  await fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
  await vi.waitFor(() => expect(session.expired).toBe(false));
  expect(JSON.parse(String(fetchMock.mock.calls[0][1]?.body))).toEqual({ email: "ann@new.example", password: "pw" });
  expect(session.me?.email).toBe("ann@new.example");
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
  expect(screen.queryByLabelText("Password")).toBeNull();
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

test("Escape can't close it: a closed dialog opens again while it's up", async () => {
  render(ReSignIn);
  const dialog = screen.getByRole<HTMLDialogElement>("dialog");
  expect(dialog.getAttribute("closedby")).toBe("none");
  dialog.close();
  dialog.dispatchEvent(new Event("close"));
  expect(dialog.open).toBe(true);
});
