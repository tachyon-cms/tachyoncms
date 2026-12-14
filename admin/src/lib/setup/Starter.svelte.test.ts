// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import Starter from "./Starter.svelte";
import { TEMPLATES } from "./templates.ts";

const template = TEMPLATES[0];

const fetchMock = vi.fn<typeof fetch>();
const answer = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });
const posts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "POST").length;

/** The session reload after the starter: `me`, access and schemas. */
const session = (url: string) =>
  answer(200, url.includes("/access") ? { collections: {}, globals: {}, schemas: true } : { id: "u1", docs: [] });

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  cleanup();
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

test("focus starts on the progress list, and each entry and the outcome are announced", async () => {
  let release = () => {};
  const held = new Promise<void>((r) => (release = r));
  fetchMock.mockImplementation(async (url, init) => {
    if (init?.method !== "POST") return session(String(url));
    if (JSON.parse(String(init.body)).slug === "pages") await held;
    return answer(201, {});
  });
  render(Starter, { template });
  const list = screen.getByRole("list", { name: "Blog starter progress" });
  await vi.waitFor(() => expect(document.activeElement).toBe(list));
  const status = screen.getByRole("status");
  await vi.waitFor(() => expect(status.textContent).toBe("Adding Pages…"));
  release();
  await vi.waitFor(() => expect(status.textContent).toBe("Your blog is ready to write in."));
  // Nothing took focus away to the page.
  expect(document.activeElement).toBe(list);
});

test("the first entry is announced before its request goes", () => {
  fetchMock.mockImplementation(() => new Promise(() => {}));
  render(Starter, { template });
  expect(screen.getByRole("status").textContent).toBe("Adding Media…");
});

test("a failure is left to the alert, not said twice", async () => {
  fetchMock.mockImplementation(async (url, init) => {
    if (init?.method !== "POST") return session(String(url));
    return JSON.parse(String(init.body)).slug === "categories" ? answer(422, { title: "Validation failed", detail: "bad" }) : answer(201, {});
  });
  render(Starter, { template });
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Categories couldn't be added: bad"));
  expect(screen.getByRole("status").textContent).toBe("");
});

test("when the session reload fails, the done line and the error both show", async () => {
  fetchMock.mockImplementation(async (_url, init) =>
    init?.method === "POST" ? answer(201, {}) : answer(503, { title: "Busy", detail: "The server is busy." }),
  );
  render(Starter, { template });
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("The server is busy."));
  expect(screen.getByText("Your blog is ready to write in.", { selector: "p.done" })).toBeTruthy();
});

test("leaving mid-apply sends nothing more and doesn't report", async () => {
  let release = () => {};
  const held = new Promise<void>((r) => (release = r));
  fetchMock.mockImplementation(async (url, init) => {
    if (init?.method !== "POST") return session(String(url));
    await held;
    return answer(201, {});
  });
  const onended = vi.fn();
  const { unmount } = render(Starter, { template, onended });
  await vi.waitFor(() => expect(posts()).toBe(1));
  unmount();
  release();
  // The schemas are still reloaded, so what was made shows in the menu.
  await vi.waitFor(() => expect(fetchMock.mock.calls.some(([url, init]) => String(url).endsWith("/api/admin/collections") && !init?.method?.match(/POST/))).toBe(true));
  expect(posts()).toBe(1);
  expect(onended).not.toHaveBeenCalled();
});

test("a template clashing with the install is refused, naming what's there, and nothing is sent", async () => {
  const existing = ["media", "site"].map((slug) => ({ id: slug, schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug, fields: [] } }));
  render(Starter, { template, existing });
  await vi.waitFor(() =>
    expect(screen.getByRole("alert").textContent).toContain(
      "Blog can't be added: this site already has media and site. Templates are for a fresh site, or one without those content types.",
    ),
  );
  expect(fetchMock).not.toHaveBeenCalled();
});

test("Try again after a failure midway sends only the rest, from a clean slate", async () => {
  let failPages = true;
  // The schemas reload after the first try fails as well; its error mustn't outlive the retry.
  let sessionDown = true;
  // Posts isn't reached until the retry, which it holds while the test looks.
  let releasePosts = () => {};
  const holdPosts = new Promise<void>((r) => (releasePosts = r));
  fetchMock.mockImplementation(async (url, init) => {
    if (init?.method !== "POST") return sessionDown ? answer(503, { title: "Busy", detail: "The server is busy." }) : session(String(url));
    const slug = JSON.parse(String(init.body)).slug;
    if (slug === "pages" && failPages) {
      failPages = false;
      return answer(500, { title: "Server error", detail: "boom" });
    }
    if (slug === "posts") await holdPosts;
    return answer(201, {});
  });
  render(Starter, { template, existing: [] });
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Pages couldn't be added: boom"));
  const sent = () => fetchMock.mock.calls.filter(([, i]) => i?.method === "POST").map(([, i]) => JSON.parse(String(i!.body)).slug);
  expect(sent()).toEqual(["media", "categories", "pages"]);
  const list = screen.getByRole("list", { name: "Blog starter progress" });
  expect(list.textContent).toMatch(/Posts\s*Not added/);
  fetchMock.mockClear();
  sessionDown = false;
  const again = screen.getByRole("button", { name: "Try again" });
  again.focus();
  await fireEvent.click(again);
  // The button is gone: focus is on the progress, and what wasn't made is waiting its turn again.
  expect(document.activeElement).toBe(list);
  expect(list.textContent).toMatch(/Media\s*Added/);
  expect(list.textContent).toMatch(/Site\s*Waiting/);
  releasePosts();
  await vi.waitFor(() => expect(screen.getByText("Your blog is ready to write in.", { selector: "p.done" })).toBeTruthy());
  expect(sent()).toEqual(["pages", "posts", "site"]);
  expect(screen.queryByRole("alert")).toBeNull();
});

test("Try again checks clashes against the schemas from before the run, even if the list changed since", async () => {
  let failPages = true;
  fetchMock.mockImplementation(async (url, init) => {
    if (init?.method !== "POST") return session(String(url));
    if (JSON.parse(String(init.body)).slug === "pages" && failPages) {
      failPages = false;
      return answer(500, { title: "Server error", detail: "boom" });
    }
    return answer(201, {});
  });
  const { rerender } = render(Starter, { template, existing: [] });
  await vi.waitFor(() => screen.getByRole("button", { name: "Try again" }));
  // The parent's list reloads and now holds what this run made.
  const own = ["media", "categories"].map((slug) => ({ id: slug, schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug, fields: [] } }));
  await rerender({ template, existing: own });
  await fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await vi.waitFor(() => expect(screen.getByText("Your blog is ready to write in.", { selector: "p.done" })).toBeTruthy());
  expect(screen.getByRole("list", { name: "Blog starter progress" }).textContent).toMatch(/Media\s*Added/);
});
