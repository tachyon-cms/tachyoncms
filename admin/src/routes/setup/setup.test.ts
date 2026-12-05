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
const calls = () => fetchMock.mock.calls.map(([url, init]) => `${init?.method ?? "GET"} ${url}`);

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("isSecureContext", true);
});
afterEach(() => {
  fetchMock.mockReset();
  vi.mocked(goto).mockReset();
  vi.unstubAllGlobals();
});

async function fill() {
  await fireEvent.input(screen.getByLabelText("Name"), { target: { value: "Ann" } });
  await fireEvent.input(screen.getByLabelText("Email"), { target: { value: " ann@example.com " } });
  await fireEvent.input(screen.getByLabelText("Password"), { target: { value: "a long password" } });
  await fireEvent.click(screen.getByRole("button", { name: "Create account" }));
}

test("201 signs in with the same email and password and ends on the dashboard", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(201, { id: "u1" }))
    .mockResolvedValueOnce(answer(200, { user: { id: "u1" } }))
    .mockResolvedValueOnce(answer(200, { id: "u1", email: "ann@example.com" }))
    .mockResolvedValueOnce(answer(200, { collections: {}, globals: {} }))
    .mockResolvedValueOnce(answer(200, { docs: [] }));
  render(Page);
  await fill();
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/", { replaceState: true }));
  expect(calls().slice(0, 3)).toEqual(["POST /api/setup", "POST /api/auth/login", "GET /api/auth/me"]);
  const login = JSON.parse(String(fetchMock.mock.calls[1][1]?.body));
  expect(login).toEqual({ email: "ann@example.com", password: "a long password" });
});

test("422 errors go to their fields and a summary", async () => {
  fetchMock.mockResolvedValueOnce(
    answer(422, { title: "Invalid", errors: [{ path: "password", message: "This password has appeared in a data breach. Choose another." }] }),
  );
  render(Page);
  await fill();
  const password = screen.getByLabelText("Password");
  await vi.waitFor(() => expect(password.getAttribute("aria-invalid")).toBe("true"));
  const described = password.getAttribute("aria-describedby")?.split(" ") ?? [];
  expect(described.map((id) => document.getElementById(id)?.textContent).join(" ")).toContain("data breach");
  // Focused rather than live, so it's read once.
  const link = screen.getByRole("link", { name: /data breach/ });
  const summary = link.closest("div");
  expect(link.getAttribute("href")).toBe("#password");
  expect(document.activeElement).toBe(summary);
  expect(summary?.getAttribute("role")).toBeNull();
  await fireEvent.click(link);
  expect(document.activeElement).toBe(password);
  expect(screen.getByLabelText("Name").getAttribute("aria-invalid")).toBe("false");
});

test("409 says setup is done, with a sign-in link", async () => {
  fetchMock.mockResolvedValueOnce(answer(409, { title: "Conflict", detail: "Setup has already been done. Sign in instead." }));
  render(Page);
  await fill();
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Setup has already been done."));
  expect(screen.queryByLabelText("Password")).toBeNull();
  expect(screen.getByRole("link", { name: "Sign in instead." }).getAttribute("href")).toBe("/admin/sign-in/");
});

test("a 503 shows the busy text and the request ID", async () => {
  fetchMock.mockResolvedValueOnce(
    new Response(JSON.stringify({ title: "Busy", requestId: "req-7" }), {
      status: 503,
      headers: { "content-type": "application/problem+json", "retry-after": "5" },
    }),
  );
  render(Page);
  await fill();
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("try again in 5 seconds"));
  expect(screen.getByRole("alert").textContent).toContain("Request ID: req-7");
});

test("the forms post, so a password can never land in the URL", () => {
  render(Page);
  expect(screen.getByRole("button", { name: "Create account" }).closest("form")?.getAttribute("method")).toBe("post");
});

test("the new password is marked new for password managers, with a show toggle", async () => {
  render(Page);
  const password = screen.getByLabelText("Password");
  expect(password.getAttribute("autocomplete")).toBe("new-password");
  await fireEvent.click(screen.getByRole("button", { name: "Show password" }));
  expect(password.getAttribute("type")).toBe("text");
  fetchMock.mockResolvedValueOnce(answer(409, { title: "Conflict" }));
  await fireEvent.submit(password.closest("form")!);
  expect(password.getAttribute("type")).toBe("password");
});

test("insecure context shows the https message, not the form", () => {
  vi.stubGlobal("isSecureContext", false);
  render(Page);
  expect(screen.getByRole("alert").textContent).toContain("Signing in needs https or localhost.");
  expect(screen.queryByLabelText("Password")).toBeNull();
});
