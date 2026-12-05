// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import Page from "./+page.svelte";

vi.mock("$app/navigation", () => ({ goto: vi.fn() }));
const { goto } = await import("$app/navigation");

const fetchMock = vi.fn<typeof fetch>();
const answer = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("isSecureContext", true);
});
afterEach(() => {
  fetchMock.mockReset();
  vi.mocked(goto).mockReset();
  vi.unstubAllGlobals();
});

async function fill(password = "pw") {
  await fireEvent.input(screen.getByLabelText("Email"), { target: { value: "ann@example.com" } });
  await fireEvent.input(screen.getByLabelText("Password"), { target: { value: password } });
  await fireEvent.click(screen.getByRole("button", { name: "Sign in" }));
}

test("insecure context shows the https message, not the form", async () => {
  vi.stubGlobal("isSecureContext", false);
  render(Page);
  expect(screen.getByRole("alert").textContent).toContain("Signing in needs https or localhost.");
  expect(screen.getByRole("alert").textContent).toContain(location.origin);
  expect(screen.queryByLabelText("Password")).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "Try anyway" }));
  expect(screen.getByLabelText("Password")).toBeTruthy();
});

test("login 200 then me 401 shows the cookie message and doesn't loop", async () => {
  fetchMock.mockResolvedValueOnce(answer(200, { user: { id: "u1" } })).mockResolvedValueOnce(answer(401));
  render(Page);
  await fill();
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("didn't keep the sign-in cookie"));
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(goto).not.toHaveBeenCalled();
});

test("a wrong password shows the server's words, keeps the fields and focuses the password", async () => {
  fetchMock.mockResolvedValueOnce(answer(401, { title: "Unauthorized", detail: "Email or password is wrong." }));
  render(Page);
  await fill("nope");
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent?.trim()).toBe("Email or password is wrong."));
  const password = screen.getByLabelText<HTMLInputElement>("Password");
  expect(password.value).toBe("nope");
  expect(document.activeElement).toBe(password);
  expect(screen.getByLabelText<HTMLInputElement>("Email").value).toBe("ann@example.com");
});

test("signed in, it goes to a safe next", async () => {
  history.replaceState(null, "", "/admin/sign-in/?next=https%3A%2F%2Fevil.test%2Fadmin%2F");
  fetchMock
    .mockResolvedValueOnce(answer(200, { user: { id: "u1" } }))
    .mockResolvedValueOnce(answer(200, { id: "u1", email: "ann@example.com" }))
    .mockResolvedValueOnce(answer(200, { collections: {}, globals: {} }))
    .mockResolvedValueOnce(answer(200, { docs: [] }));
  render(Page);
  await fill();
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/", { replaceState: true }));
  const body = JSON.parse(String(fetchMock.mock.calls[0][1]?.body));
  expect(body).toEqual({ email: "ann@example.com", password: "pw" });
  expect(String(fetchMock.mock.calls[0][0])).not.toContain("pw");
});

test("a next the router can't place is opened as a page load", async () => {
  history.replaceState(null, "", "/admin/sign-in/?next=%2Fadmin%2Fcollections%2Farticles%2F");
  fetchMock
    .mockResolvedValueOnce(answer(200, { user: { id: "u1" } }))
    .mockResolvedValueOnce(answer(200, { id: "u1", email: "ann@example.com" }))
    .mockResolvedValueOnce(answer(200, { collections: {}, globals: {} }))
    .mockResolvedValueOnce(answer(200, { docs: [] }));
  vi.mocked(goto).mockRejectedValueOnce(new Error("no route"));
  const replace = vi.fn();
  vi.stubGlobal("location", { ...location, search: location.search, origin: location.origin, replace });
  render(Page);
  await fill();
  await vi.waitFor(() => expect(replace).toHaveBeenCalledWith("/admin/collections/articles/"));
  expect(screen.queryByRole("alert")).toBeNull();
});

test("the password fields let a password manager in", () => {
  render(Page);
  expect(screen.getByLabelText("Email").getAttribute("autocomplete")).toBe("username");
  expect(screen.getByLabelText("Password").getAttribute("autocomplete")).toBe("current-password");
  expect(screen.getByLabelText("Password").closest("form")?.getAttribute("method")).toBe("post");
});
