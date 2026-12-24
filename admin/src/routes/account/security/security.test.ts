// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { createRawSnippet } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import text from "#lib/i18n/account.json";
import { addText } from "#lib/i18n/t.ts";
import { session } from "#lib/session.svelte.ts";
import Layout from "../+layout.svelte";
import Page from "./+page.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/account/security/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

addText(text); // the layout's text; the page renders inside it
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const problem = (status: number, body: Record<string, unknown>) =>
  new Response(JSON.stringify({ status, title: "Refused", ...body }), { status, headers: { "content-type": "application/problem+json" } });
const aubrey = { id: "u1", email: "aubrey@example.com", role: "author", name: "Aubrey" };
const at = "2026-12-20T10:00:00Z";
const sessionRow = (id: string, current = false) => ({ id, createdAt: at, lastSeenAt: at, expiresAt: "2099-01-01T00:00:00Z", userAgent: null, ip: null, current });
const key = (id: string, expiresAt: string | null = null) => ({ id, name: id, prefix: id, scopes: ["admin"], expiresAt, lastUsedAt: null, createdAt: at });

let sessions = [sessionRow("s0", true), sessionRow("s1"), sessionRow("s2")];
let keys: unknown[] | 403 = [key("k1"), key("k2"), key("k3"), key("old", "2020-01-01T00:00:00Z")];
let change: () => Response | Promise<Response> = () => new Response(null, { status: 204 });
// A test that needs a list's answer held open sets this; undefined answers from the lists above.
let lists: (path: string) => Promise<Response> | undefined = () => undefined;
/** An answer held open until `release` is called. */
function pending() {
  let release!: (r: Response) => void;
  const answer = new Promise<Response>((r) => (release = r));
  return { answer, release };
}
const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const path = new URL(url, "https://cms.test").pathname;
  const held = lists(path);
  if (held) return held;
  if (path === "/api/auth/sessions") return json({ docs: sessions });
  if (path === "/api/auth/keys") return keys === 403 ? problem(403, { detail: "No keys for you." }) : json({ docs: keys });
  if (path === "/api/auth/password" && init?.method === "POST") return change();
  throw new Error(`unexpected ${url}`);
});
const posts = () => fetchMock.mock.calls.filter(([u, i]) => u === "/api/auth/password" && i?.method === "POST");

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  Object.assign(session, { me: aubrey });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.unstubAllGlobals();
  sessions = [sessionRow("s0", true), sessionRow("s1"), sessionRow("s2")];
  keys = [key("k1"), key("k2"), key("k3"), key("old", "2020-01-01T00:00:00Z")];
  change = () => new Response(null, { status: 204 });
  lists = () => undefined;
});

const current = () => screen.getByLabelText("Current password", { selector: "input" }) as HTMLInputElement;
const next = () => screen.getByLabelText("New password", { selector: "input" }) as HTMLInputElement;
const submit = () => screen.getByRole("button", { name: "Change password" });
async function fill(cur: string, nw: string) {
  await fireEvent.input(current(), { target: { value: cur } });
  await fireEvent.input(next(), { target: { value: nw } });
}

test("Password and sessions is the current tab", () => {
  render(Layout, { children: createRawSnippet(() => ({ render: () => "<p></p>" })) });
  const tab = screen.getByRole("link", { name: "Password and sessions" });
  expect(tab.getAttribute("href")).toBe("/admin/account/security/");
  expect(tab.getAttribute("aria-current")).toBe("page");
  expect(screen.getByRole("link", { name: "Profile" }).getAttribute("aria-current")).toBeNull();
});

test("the warning counts other sessions and keys", async () => {
  render(Page);
  // The expired key has stopped already, so it isn't counted.
  expect(
    await screen.findByText("When you change it, your 2 other sessions end, your 3 API keys stop working, and every preview and share link you made ends."),
  ).toBeTruthy();
  expect(current().getAttribute("autocomplete")).toBe("current-password");
  expect(next().getAttribute("autocomplete")).toBe("new-password");
});

test("with no other sessions and no keys, the warning is only the links part", async () => {
  sessions = [sessionRow("s0", true)];
  keys = [];
  render(Page);
  expect(await screen.findByText("When you change it, every preview and share link you made ends.")).toBeTruthy();
});

test("one of each is said in the singular", async () => {
  sessions = [sessionRow("s0", true), sessionRow("s1")];
  keys = [key("k1")];
  render(Page);
  expect(await screen.findByText("When you change it, your other session ends, your API key stops working, and every preview and share link you made ends.")).toBeTruthy();
});

test("a 403 on the keys list counts as no keys, not an error", async () => {
  keys = 403;
  render(Page);
  expect(await screen.findByText("When you change it, your 2 other sessions end and every preview and share link you made ends.")).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
});

test("before the lists load, the warning doesn't say a count", async () => {
  render(Page);
  expect(
    await screen.findByText("When you change it, your other sessions end, your API keys stop working, and every preview and share link you made ends."),
  ).toBeTruthy();
});

test("a client check refuses before sending", async () => {
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "short");
  await fireEvent.click(submit());
  const message = "A password needs at least 12 characters.";
  await waitFor(() => expect(document.getElementById(next().getAttribute("aria-describedby")!.split(" ").at(-1)!)?.textContent).toBe(message));
  expect(next().getAttribute("aria-invalid")).toBe("true");
  expect(document.activeElement?.textContent).toContain(message); // the error summary
  expect(posts()).toHaveLength(0);
});

test("your own email is refused as the new password", async () => {
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "Aubrey@Example.com");
  await fireEvent.click(submit());
  expect(await screen.findAllByText("A password can't be the account's email.", { exact: false })).not.toHaveLength(0);
  expect(posts()).toHaveLength(0);
});

test("204 clears both fields and says what ended", async () => {
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  expect(
    await screen.findByText("Password changed. Your other sessions ended, your API keys were revoked and your preview and share links ended.", { selector: ".banner p" }),
  ).toBeTruthy();
  expect(JSON.parse(posts()[0][1]!.body as string)).toEqual({ current: "old-password-here", new: "a-brand-new-passphrase" });
  expect(current().value).toBe("");
  expect(next().value).toBe("");
});

test("the warning updates after the post-change reload", async () => {
  render(Page);
  await screen.findByText("your 2 other sessions end", { exact: false });
  // What the server keeps after a change: this session, and no keys.
  sessions = [sessionRow("s0", true)];
  keys = [];
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  expect(await screen.findByText("When you change it, every preview and share link you made ends.")).toBeTruthy();
  expect(fetchMock.mock.calls.filter(([u]) => u === "/api/auth/sessions")).toHaveLength(2);
});

test("while the post-change reload is open, the warning says no count", async () => {
  render(Page);
  await screen.findByText("your 2 other sessions end", { exact: false });
  const later = pending();
  lists = (path) => (path === "/api/auth/sessions" || path === "/api/auth/keys" ? later.answer : undefined);
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  await screen.findByText("Password changed.", { exact: false, selector: ".banner p" });
  expect(
    screen.getByText("When you change it, your other sessions end, your API keys stop working, and every preview and share link you made ends."),
  ).toBeTruthy();
});

test("a first load answering after the reload can't put back its count", async () => {
  const first = pending();
  lists = (path) => (path === "/api/auth/sessions" ? first.answer : undefined);
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  lists = () => undefined;
  sessions = [sessionRow("s0", true)];
  keys = [];
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  const now = "When you change it, every preview and share link you made ends.";
  await screen.findByText(now);
  // The first load's answer, from before the change, arrives last.
  first.release(json({ docs: [sessionRow("s0", true), sessionRow("s1"), sessionRow("s2")] }));
  await new Promise((r) => setTimeout(r, 0));
  expect(screen.getByText(now)).toBeTruthy();
  expect(screen.queryByText("your 2 other sessions end", { exact: false })).toBeNull();
});

test("the change is announced in the live region that's always there", async () => {
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  const region = [...document.querySelectorAll('[role="status"]')].find((e) => e.textContent === "")!;
  expect(region).toBeTruthy();
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  await waitFor(() => expect(region.textContent).toBe("Password changed. Your other sessions ended, your API keys were revoked and your preview and share links ended."));
});

test("the change is said by one live region only, and the banner shows it", async () => {
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  const sentence = "Password changed. Your other sessions ended, your API keys were revoked and your preview and share links ended.";
  await screen.findByText(sentence, { selector: ".banner p" });
  const live = [...document.querySelectorAll('[role="status"], [role="alert"], [aria-live]')].filter((e) => e.textContent?.includes(sentence));
  expect(live).toHaveLength(1);
});

test("a 429 shows the server's sentence", async () => {
  change = () => problem(429, { detail: "Too many tries. Wait a minute, then try again." });
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  expect((await screen.findByRole("alert")).textContent).toContain("Too many tries. Wait a minute, then try again.");
  expect(current().getAttribute("aria-invalid")).toBeNull();
});

test("a coded 403 lands under Current", async () => {
  change = () => problem(403, { detail: "Your current password is wrong.", code: "current_password" });
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("not-it", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  const message = "That password isn't right, or there have been too many tries. Wait a few minutes and try again.";
  await waitFor(() => expect(current().getAttribute("aria-invalid")).toBe("true"));
  expect(document.getElementById(current().getAttribute("aria-describedby")!)?.textContent).toBe(message);
  expect(document.activeElement?.textContent).toContain(message);
  expect(current().value).toBe("not-it");
});

test("a 403 without the code is the server's sentence, not a field error", async () => {
  change = () => problem(403, { detail: "Change a password from a signed-in session, not with an API key." });
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  expect((await screen.findByRole("alert")).textContent).toContain("Change a password from a signed-in session, not with an API key.");
  expect(current().getAttribute("aria-invalid")).toBeNull();
});

test("a 422 at new lands under New", async () => {
  change = () => problem(422, { errors: [{ path: "new", message: "That password is too common." }] });
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  await waitFor(() => expect(next().getAttribute("aria-invalid")).toBe("true"));
  expect(screen.getAllByText("That password is too common.", { exact: false }).length).toBeGreaterThan(0);
});

test("Change password sends once on a double click", async () => {
  let release!: (r: Response) => void;
  change = () => new Promise<Response>((r) => (release = r));
  // The lists never answer, so nothing else moves while the clicks land.
  lists = (path) => (path === "/api/auth/sessions" || path === "/api/auth/keys" ? pending().answer : undefined);
  render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  const button = submit();
  await fireEvent.click(button);
  await fireEvent.click(button);
  expect(posts()).toHaveLength(1);
  release(new Response(null, { status: 204 }));
  await screen.findByText("Password changed.", { exact: false, selector: ".banner p" });
});
