// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { flushSync } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import Page from "./+page.svelte";
import { forgetSetupToken, setupToken, takeSetupToken } from "#lib/setup/token.ts";

vi.mock("$app/navigation", () => ({ goto: vi.fn() }));
// The templates arrive by import() on Finish; `chunk.fails` makes that load fail, as an old tab's
// would after a deploy.
const chunk = vi.hoisted(() => ({ fails: false }));
vi.mock("#lib/setup/templates.ts", async (load) => {
  const real = await load<typeof import("#lib/setup/templates.ts")>();
  return {
    ...real,
    get TEMPLATES() {
      if (chunk.fails) throw new TypeError("Failed to fetch dynamically imported module");
      return real.TEMPLATES;
    },
  };
});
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
  chunk.fails = false;
  fetchMock.mockReset();
  vi.mocked(goto).mockReset();
  vi.unstubAllGlobals();
  forgetSetupToken();
  history.replaceState(null, "", "/");
});

const sent = (i = 0) => JSON.parse(String(fetchMock.mock.calls[i][1]?.body));

test("the screen takes #token= from the setup link, drops it from the address, and sends it", async () => {
  history.replaceState({ kept: 1 }, "", "/admin/setup?other=1#token=abc-_9");
  takeSetupToken();
  expect(location.href).toBe(`${location.origin}/admin/setup?other=1`);
  expect(history.state).toEqual({ kept: 1 });
  expect(localStorage.length + sessionStorage.length).toBe(0);
  render(Page);
  // The link carried it, so there's nothing to paste.
  expect(screen.queryByLabelText("Setup token")).toBeNull();
  fetchMock.mockResolvedValueOnce(answer(409, { title: "Conflict" }));
  await fill();
  await vi.waitFor(() => expect(calls()).toEqual(["POST /api/setup"]));
  expect(sent()).toEqual({ name: "Ann", email: "ann@example.com", password: "a long password", token: "abc-_9" });
});

test("a ?token= is dropped from the address but never used", async () => {
  history.replaceState(null, "", "/admin/setup/?token=leaked&other=1#top");
  takeSetupToken();
  expect(location.pathname + location.search + location.hash).toBe("/admin/setup/?other=1#top");
  expect(setupToken()).toBe("");
  // So the owner is asked for the one from the log.
  render(Page);
  expect(screen.getByLabelText("Setup token")).toBeTruthy();
});

test("only a setup address gives up a token", () => {
  history.replaceState(null, "", "/admin/sign-in/?token=abc#token=def");
  takeSetupToken();
  expect(location.search + location.hash).toBe("?token=abc#token=def");
  expect(setupToken()).toBe("");
});

test("without a link, a Setup token field says where to find it", async () => {
  render(Page);
  const field = screen.getByLabelText("Setup token");
  expect(field.getAttribute("autocomplete")).toBe("off");
  const hint = document.getElementById(field.getAttribute("aria-describedby") ?? "");
  expect(hint?.textContent).toBe("It's in the server log, in the line that starts with setup needed.");
  await fireEvent.input(field, { target: { value: " pasted " } });
  fetchMock.mockResolvedValueOnce(answer(409, { title: "Conflict" }));
  await fill();
  await vi.waitFor(() => expect(calls()).toEqual(["POST /api/setup"]));
  expect(sent().token).toBe("pasted");
});

test("403 setup_token shows the hint as the token field's error", async () => {
  history.replaceState(null, "", "/admin/setup/#token=stale");
  takeSetupToken();
  render(Page);
  fetchMock.mockResolvedValueOnce(
    answer(403, { title: "Forbidden", code: "setup_token", detail: "The setup token is missing or wrong." }),
  );
  await fill();
  const field = await screen.findByLabelText("Setup token");
  await vi.waitFor(() => expect(document.activeElement).toBe(field));
  // The link's token isn't shown; the owner pastes the one from the log.
  expect((field as HTMLInputElement).value).toBe("");
  expect(setupToken()).toBe("");
  expect(field.getAttribute("aria-invalid")).toBe("true");
  const error = document.getElementById(field.getAttribute("aria-describedby") ?? "");
  expect(error?.textContent).toBe("It's in the server log, in the line that starts with setup needed.");
  expect(screen.queryByRole("alert")).toBeNull();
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

/** Setup, sign-in and a session whose install has no collections of its own, as an Admin. */
function freshInstall() {
  fetchMock
    .mockResolvedValueOnce(answer(201, { id: "u1" }))
    .mockResolvedValueOnce(answer(200, { user: { id: "u1" } }))
    .mockResolvedValueOnce(answer(200, { id: "u1", email: "ann@example.com", role: "admin" }))
    .mockResolvedValueOnce(answer(200, { collections: {}, globals: {}, schemas: true, users: true }))
    .mockResolvedValueOnce(
      answer(200, { docs: [{ id: "c1", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", fields: [] } }] }),
    );
}

test("an Admin on an install with nothing of its own gets step 2; Nothing ends on the dashboard", async () => {
  freshInstall();
  render(Page);
  await fill();
  await vi.waitFor(() => expect(screen.getByRole("heading", { name: "Start with" })).toBeTruthy());
  expect(goto).not.toHaveBeenCalled();
  const blog = screen.getByRole("radio", { name: /^Blog/ }) as HTMLInputElement;
  expect(blog.checked).toBe(true);
  await fireEvent.click(screen.getByRole("radio", { name: /^Nothing/ }));
  await fireEvent.click(screen.getByRole("button", { name: "Finish setup" }));
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/", { replaceState: true }));
  expect(calls().filter((c) => c === "POST /api/admin/collections")).toEqual([]);
});

test("Blog applies the starter entry by entry, reports a skipped one, then offers the dashboard", async () => {
  freshInstall();
  render(Page);
  await fill();
  await vi.waitFor(() => screen.getByRole("heading", { name: "Start with" }));
  fetchMock.mockImplementation(async (_url, init) => {
    const slug = init?.body ? JSON.parse(String(init.body)).slug : "";
    if (init?.method === "POST") return slug === "categories" ? answer(409, { title: "Conflict", code: "taken", detail: "collection `categories` already exists" }) : answer(201, {});
    return answer(200, String(_url).includes("/access") ? { collections: {}, globals: {}, schemas: true } : { id: "u1", docs: [] });
  });
  await fireEvent.click(screen.getByRole("button", { name: "Finish setup" }));
  const progress = await screen.findByRole("list", { name: "Blog starter progress" });
  await vi.waitFor(() => expect(progress.textContent).toContain("Posts"));
  await vi.waitFor(() => expect(screen.getByText("Categories already existed, so it was left as it was.")).toBeTruthy());
  expect(progress.textContent).toMatch(/Categories\s*Already there, skipped/);
  expect(progress.textContent).toMatch(/Posts\s*Added/);
  expect(calls().filter((c) => c === "POST /api/admin/collections")).toHaveLength(5);
  await fireEvent.click(screen.getByRole("button", { name: "Go to the dashboard" }));
  expect(goto).toHaveBeenCalledWith("/admin/", { replaceState: true });
});

test("an error stops the starter and says where, with what was made kept", async () => {
  freshInstall();
  render(Page);
  await fill();
  await vi.waitFor(() => screen.getByRole("heading", { name: "Start with" }));
  fetchMock.mockImplementation(async (_url, init) => {
    const slug = init?.body ? JSON.parse(String(init.body)).slug : "";
    if (init?.method === "POST")
      return slug === "pages"
        ? answer(422, { title: "Validation failed", errors: [{ path: "slug", message: "is taken by a block" }] })
        : answer(201, {});
    return answer(200, String(_url).includes("/access") ? { collections: {}, globals: {}, schemas: true } : { id: "u1", docs: [] });
  });
  await fireEvent.click(screen.getByRole("button", { name: "Finish setup" }));
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Pages couldn't be added: slug: is taken by a block"));
  const progress = screen.getByRole("list", { name: "Blog starter progress" });
  expect(progress.textContent).toMatch(/Media\s*Added/);
  expect(progress.textContent).toMatch(/Pages\s*Couldn't be added/);
  expect(progress.textContent).toMatch(/Posts\s*Not added/);
  expect(calls().filter((c) => c === "POST /api/admin/collections")).toHaveLength(3);
  expect(screen.getByRole("button", { name: "Try again" })).toBeTruthy();
});

test("Finish is busy while the template loads, and a template that won't load says so", async () => {
  freshInstall();
  render(Page);
  await fill();
  await vi.waitFor(() => screen.getByRole("heading", { name: "Start with" }));
  chunk.fails = true;
  const finish = screen.getByRole("button", { name: "Finish setup" });
  await fireEvent.click(finish);
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("The server didn't answer."));
  expect((finish as HTMLButtonElement).disabled).toBe(false);
  expect(calls().filter((c) => c === "POST /api/admin/collections")).toEqual([]);
  // Once it loads, Finish goes on as usual, busy while the template loads.
  chunk.fails = false;
  fetchMock.mockImplementation(() => new Promise(() => {}));
  finish.click();
  flushSync();
  expect((finish as HTMLButtonElement).disabled).toBe(true);
  expect(await screen.findByRole("list", { name: "Blog starter progress" })).toBeTruthy();
});
