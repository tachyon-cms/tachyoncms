// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { createRawSnippet } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import text from "#lib/i18n/account.json";
import { addText } from "#lib/i18n/t.ts";
import { ago } from "#lib/i18n/ago.ts";
import { reSignIn, session, signOut } from "#lib/session.svelte.ts";
import type { SessionInfo } from "#lib/users/sessions.ts";
import Layout from "../+layout.svelte";
import Page from "./+page.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/account/security/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
vi.mock("#lib/session.svelte.ts", async (actual) => ({ ...(await actual<typeof import("#lib/session.svelte.ts")>()), signOut: vi.fn(async () => {}) }));

addText(text); // the layout's text; the page renders inside it
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const problem = (status: number, body: Record<string, unknown>) =>
  new Response(JSON.stringify({ status, title: "Refused", ...body }), { status, headers: { "content-type": "application/problem+json" } });
const aubrey = { id: "u1", email: "aubrey@example.com", role: "author", name: "Aubrey" };
const at = "2026-12-20T10:00:00Z";
const sessionRow = (id: string, current = false): SessionInfo => ({ id, createdAt: at, lastSeenAt: at, expiresAt: "2099-01-01T00:00:00Z", userAgent: null, ip: null, current });
const key = (id: string, expiresAt: string | null = null) => ({ id, name: id, prefix: id, scopes: ["admin"], expiresAt, lastUsedAt: null, createdAt: at });

let sessions = [sessionRow("s0", true), sessionRow("s1"), sessionRow("s2")];
let keys: unknown[] | 403 = [key("k1"), key("k2"), key("k3"), key("old", "2020-01-01T00:00:00Z")];
let change: () => Response | Promise<Response> = () => new Response(null, { status: 204 });
// What `DELETE /api/auth/sessions/{id}` answers for each id; 204 unless set.
let end: (id: string) => Response | Promise<Response> = () => new Response(null, { status: 204 });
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
  if (path === "/api/auth/me") return me();
  if (path === "/api/auth/login") return json({ user: session.me });
  if (path.startsWith("/api/auth/sessions/") && init?.method === "DELETE") {
    const id = decodeURIComponent(path.split("/").at(-1)!);
    const answer = await end(id);
    if (answer.status === 204 || answer.status === 404) sessions = sessions.filter((s) => s.id !== id);
    return answer;
  }
  throw new Error(`unexpected ${url}`);
});
let me = () => json(session.me);
const deletes = () => fetchMock.mock.calls.filter(([, i]) => i?.method === "DELETE").map(([u]) => u);
const posts = () => fetchMock.mock.calls.filter(([u, i]) => u === "/api/auth/password" && i?.method === "POST");

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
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
  end = () => new Response(null, { status: 204 });
  me = () => json(session.me);
  session.expired = false;
  vi.mocked(signOut).mockClear();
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
  const message = "That password isn't right, or there have been too many tries. After too many, you're locked out for 15 minutes, or however long this server is set to.";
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

test("a change held for re-sign-in is never sent after you've left", async () => {
  let sent = 0;
  change = () => (++sent === 1 ? problem(401, {}) : new Response(null, { status: 204 }));
  me = () => problem(401, {});
  const { unmount } = render(Page);
  await screen.findByRole("button", { name: "Change password" });
  await fill("old-password-here", "a-brand-new-passphrase");
  await fireEvent.click(submit());
  await waitFor(() => expect(session.expired).toBe(true));
  unmount();
  me = () => json(session.me);
  expect(await reSignIn("aubrey@example.com", "pw")).toBe("same");
  await new Promise((r) => setTimeout(r, 20));
  expect(sent).toBe(1);
});

const safari = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.2 Mobile/15E148 Safari/604.1";
const firefox = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14.2; rv:121.0) Gecko/20100101 Firefox/121.0";
const chrome = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
const ago_ = (ms: number) => new Date(Date.now() - ms).toISOString();
const day = (iso: string) => new Intl.DateTimeFormat("en", { day: "numeric", month: "short" }).format(new Date(iso));
const three = () => [
  { ...sessionRow("s0", true), userAgent: firefox, ip: "203.0.113.7" },
  { ...sessionRow("s1"), userAgent: safari, ip: "198.51.100.4", lastSeenAt: ago_(3 * 3600_000) },
  { ...sessionRow("s2"), userAgent: chrome, lastSeenAt: ago_(90_000) },
];
const table = async () => screen.findByRole("table");
const rowOf = (name: string) => screen.getAllByRole("row").find((r) => r.textContent?.includes(name))!;
const dialog = () => screen.getByRole("dialog");
const liveRegion = () => [...document.querySelectorAll('p[role="status"].vh')].at(-1)!;

test("rows read device, IP, activity, sign-in and end dates", async () => {
  sessions = three();
  render(Page);
  await table();
  const iphone = rowOf("Safari on iPhone");
  expect(iphone.textContent).toContain("198.51.100.4");
  const seen = iphone.querySelector("time")!;
  expect(seen.getAttribute("datetime")).toBe(sessions[1].lastSeenAt);
  expect(seen.textContent).toBe(ago(sessions[1].lastSeenAt));
  expect(seen.getAttribute("title")).toBeTruthy(); // the exact time
  expect(iphone.textContent).toContain(`Signed in ${day(at)}`);
  expect(iphone.textContent).toContain(`Ends ${day("2099-01-01T00:00:00Z")}`);
  // The raw agent is the device's tooltip, as text.
  expect(screen.getByText("Safari on iPhone", { selector: "[title]" }).getAttribute("title")).toBe(safari);
  // Seen 90 s ago is still now: the server moves lastSeenAt at most once a minute.
  expect(rowOf("Chrome on Windows").textContent).toContain("Active now");
  expect(rowOf("Chrome on Windows").querySelector("time")).toBeNull();
  expect(screen.getByRole("region", { name: "Where you're signed in" })).toBeTruthy();
});

test("the current row says This device and signs out", async () => {
  sessions = three();
  render(Page);
  await table();
  const mine = rowOf("Firefox on macOS");
  expect(mine.textContent).toContain("This device");
  expect(mine.textContent).toContain("Active now");
  await fireEvent.click(screen.getByRole("button", { name: "Sign out Firefox on macOS" }));
  expect(signOut).toHaveBeenCalledOnce();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByRole("button", { name: /End session Firefox/ })).toBeNull();
});

for (const status of [204, 404])
  test(`End session confirms, then removes the row on ${status}`, async () => {
    sessions = three();
    end = () => new Response(status === 204 ? null : JSON.stringify({ status, title: "Not found" }), { status, headers: { "content-type": "application/problem+json" } });
    render(Page);
    await table();
    const opener = screen.getByRole("button", { name: "End session Safari on iPhone" });
    opener.focus();
    await fireEvent.click(opener);
    expect(dialog().getAttribute("aria-labelledby")).toBeTruthy();
    expect(screen.getByRole("heading", { name: "End the session on Safari on iPhone?" })).toBe(document.activeElement);
    expect(dialog().textContent).toContain("That browser is signed out at its next click.");
    expect(document.getElementById(dialog().getAttribute("aria-describedby")!)?.textContent).toContain("That browser is signed out at its next click.");
    expect(deletes()).toHaveLength(0);
    await fireEvent.click(within(dialog()).getByRole("button", { name: "End session" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(deletes()).toEqual(["/api/auth/sessions/s1"]);
    expect(screen.queryByText("Safari on iPhone")).toBeNull();
    await waitFor(() => expect(liveRegion().textContent).toBe("Ended the session on Safari on iPhone."));
    // The list and the warning load again.
    await screen.findByText("When you change it, your other session ends,", { exact: false });
  });

test("Cancel ends nothing and gives focus back to the button, though a click left it on the body", async () => {
  sessions = three();
  render(Page);
  await table();
  const opener = screen.getByRole("button", { name: "End session Safari on iPhone" });
  // A click in Safari leaves the focus on the body, not the button.
  expect(document.activeElement).toBe(document.body);
  await fireEvent.click(opener);
  await fireEvent.click(within(dialog()).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(document.activeElement).toBe(opener);
  expect(deletes()).toHaveLength(0);
});

test("a failed End session stays open and says why", async () => {
  sessions = three();
  end = () => problem(500, { detail: "Something broke." });
  render(Page);
  await table();
  await fireEvent.click(screen.getByRole("button", { name: "End session Safari on iPhone" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End session" }));
  expect((await screen.findByRole("alert")).textContent).toContain("Something broke.");
  expect(dialog()).toBeTruthy();
  expect(rowOf("Safari on iPhone")).toBeTruthy();
});

test("End all other sessions goes one by one and stops on a failure", async () => {
  sessions = [...three(), { ...sessionRow("s3"), userAgent: "curl/8.4.0" }];
  // s1 is already gone (404, done); s2 fails, so s2 and s3 are what's left.
  end = (id) => (id === "s1" ? new Response(null, { status: 404 }) : id === "s2" ? problem(500, { detail: "Something broke." }) : new Response(null, { status: 204 }));
  render(Page);
  await table();
  await fireEvent.click(screen.getByRole("button", { name: "End all other sessions" }));
  expect(screen.getByRole("heading", { name: "End your 3 other sessions?" })).toBe(document.activeElement);
  expect(dialog().textContent).toContain("Those browsers are signed out at their next click. This one stays signed in.");
  const progress: string[] = [];
  const watch = new MutationObserver(() => progress.push(dialog().querySelector('[role="status"]')?.textContent ?? ""));
  watch.observe(dialog(), { subtree: true, childList: true, characterData: true });
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End all other sessions" }));
  const alert = await screen.findByRole("alert");
  watch.disconnect();
  expect(deletes()).toEqual(["/api/auth/sessions/s1", "/api/auth/sessions/s2"]);
  expect(alert.textContent).toContain("Chrome on Windows and curl are still signed in.");
  expect(alert.textContent).toContain("Something broke.");
  expect(progress).toContain("Ending session 1 of 3…");
  expect(progress).toContain("Ending session 2 of 3…");
  expect(screen.queryByText("Safari on iPhone")).toBeNull();
  // Trying again goes on with what's left.
  end = () => new Response(null, { status: 204 });
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End all other sessions" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(deletes()).toEqual(["/api/auth/sessions/s1", "/api/auth/sessions/s2", "/api/auth/sessions/s2", "/api/auth/sessions/s3"]);
  // Counted across both tries: s1 (404), then s2 and s3.
  await waitFor(() => expect(liveRegion().textContent).toBe("Ended your 3 other sessions."));
  expect(screen.getAllByRole("row")).toHaveLength(2); // the header and this one
  expect(screen.queryByRole("button", { name: "End all other sessions" })).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Where you're signed in" }));
});

test("after a removal focus moves to the next row's action", async () => {
  sessions = three();
  render(Page);
  await table();
  await fireEvent.click(screen.getByRole("button", { name: "End session Safari on iPhone" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End session" }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "End session Chrome on Windows" })));
  // The last row: nothing after it, so the section heading.
  await fireEvent.click(screen.getByRole("button", { name: "End session Chrome on Windows" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End session" }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Where you're signed in" })));
});

test("a failed sessions list says so with the request id", async () => {
  lists = (path) => (path === "/api/auth/sessions" ? Promise.resolve(problem(500, { detail: "The list broke.", requestId: "req-1" })) : undefined);
  render(Page);
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("The list broke.");
  expect(alert.textContent).toContain("req-1");
});

test("the same result twice in a row is read out twice", async () => {
  sessions = [sessionRow("s0", true), { ...sessionRow("s1"), userAgent: chrome }];
  render(Page);
  await table();
  const said: string[] = [];
  const region = liveRegion();
  const watch = new MutationObserver(() => said.push(region.textContent ?? ""));
  watch.observe(region, { subtree: true, childList: true, characterData: true });
  const sentence = "Ended your other session.";
  // Another browser signs in while the first one ends.
  end = (id) => {
    if (id === "s1") sessions = [...sessions, { ...sessionRow("s2"), userAgent: chrome }];
    return new Response(null, { status: 204 });
  };
  await fireEvent.click(screen.getByRole("button", { name: "End all other sessions" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End all other sessions" }));
  await waitFor(() => expect(region.textContent).toBe(sentence));
  await waitFor(() => expect(screen.getAllByRole("row")).toHaveLength(3));
  await fireEvent.click(screen.getByRole("button", { name: "End all other sessions" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End all other sessions" }));
  await waitFor(() => expect(deletes()).toEqual(["/api/auth/sessions/s1", "/api/auth/sessions/s2"]));
  await waitFor(() => expect(said.filter((x) => x === sentence)).toHaveLength(2));
  watch.disconnect();
  expect(said.filter((x) => x === sentence)).toHaveLength(2);
  expect(said[said.indexOf(sentence) + 1]).toBe("");
});

test("rows with the same device words are told apart by IP, else by when they were seen", async () => {
  sessions = [
    sessionRow("s0", true),
    { ...sessionRow("s1"), userAgent: chrome, ip: "198.51.100.1", lastSeenAt: ago_(3 * 3600_000) },
    { ...sessionRow("s2"), userAgent: chrome, ip: "198.51.100.2", lastSeenAt: ago_(3 * 3600_000) },
    { ...sessionRow("s3"), userAgent: safari, ip: "198.51.100.9", lastSeenAt: ago_(3 * 3600_000) },
    { ...sessionRow("s4"), userAgent: safari, ip: "198.51.100.9", lastSeenAt: ago_(0) },
  ];
  render(Page);
  await table();
  expect(screen.getByRole("button", { name: "End session Chrome on Windows (198.51.100.1)" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "End session Chrome on Windows (198.51.100.2)" })).toBeTruthy();
  const seen = `End session Safari on iPhone (seen ${ago(sessions[3].lastSeenAt)})`;
  expect(screen.getByRole("button", { name: seen })).toBeTruthy();
  expect(screen.getByRole("button", { name: "End session Safari on iPhone (seen just now)" })).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "End session Chrome on Windows (198.51.100.2)" }));
  expect(screen.getByRole("heading", { name: "End the session on Chrome on Windows (198.51.100.2)?" })).toBeTruthy();
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End session" }));
  await waitFor(() => expect(liveRegion().textContent).toBe("Ended the session on Chrome on Windows (198.51.100.2)."));
  // The one left is the only Chrome on Windows now.
  expect(screen.getByRole("button", { name: "End session Chrome on Windows" })).toBeTruthy();
});

test("Cancel after a partial failure says how many ended", async () => {
  sessions = three();
  end = (id) => (id === "s1" ? new Response(null, { status: 204 }) : problem(500, { detail: "Something broke." }));
  render(Page);
  await table();
  await fireEvent.click(screen.getByRole("button", { name: "End all other sessions" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End all other sessions" }));
  await screen.findByRole("alert");
  await fireEvent.click(within(dialog()).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  await waitFor(() => expect(liveRegion().textContent).toBe("Ended your other session."));
});

test("End all closes when a reload finds nothing left to end", async () => {
  sessions = three();
  // s2's answer is lost, but the server ended it: the reload after s1 finds none left.
  end = (id) => {
    if (id === "s1") return new Response(null, { status: 204 });
    sessions = sessions.filter((x) => x.id !== id);
    return problem(500, { detail: "Something broke." });
  };
  render(Page);
  await table();
  await fireEvent.click(screen.getByRole("button", { name: "End all other sessions" }));
  await fireEvent.click(within(dialog()).getByRole("button", { name: "End all other sessions" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await waitFor(() => expect(liveRegion().textContent).toBe("Ended your other session."));
  expect(document.body.textContent).not.toMatch(/\b0 other/);
  expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Where you're signed in" }));
});

test("This device comes first, then the server's order", async () => {
  sessions = [{ ...sessionRow("s1"), userAgent: safari }, { ...sessionRow("s0", true), userAgent: firefox }, { ...sessionRow("s2"), userAgent: chrome }];
  render(Page);
  await table();
  const order = screen.getAllByRole("row").slice(1).map((r) => r.querySelector("[title]")?.textContent);
  expect(order).toEqual(["Firefox on macOS", "Safari on iPhone", "Chrome on Windows"]);
});

test("rows alike in device, IP and time are numbered", async () => {
  sessions = [sessionRow("s0", true), { ...sessionRow("s1"), userAgent: chrome, ip: "198.51.100.1" }, { ...sessionRow("s2"), userAgent: chrome, ip: "198.51.100.1" }];
  render(Page);
  await table();
  expect(screen.getByRole("button", { name: "End session Chrome on Windows, 1" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "End session Chrome on Windows, 2" })).toBeTruthy();
});

test("the two Show buttons say which password", async () => {
  render(Page);
  expect(await screen.findByRole("button", { name: "Show current password" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Show new password" })).toBeTruthy();
});

test("relative times move on once a minute", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "Date"] });
  try {
    sessions = [sessionRow("s0", true), { ...sessionRow("s1"), userAgent: safari, lastSeenAt: ago_(3 * 3600_000) }];
    render(Page);
    // The testing library's waits poll with setInterval, faked here: settle the loads by hand.
    for (let i = 0; i < 5; i++) await vi.advanceTimersByTimeAsync(0);
    const time = () => rowOf("Safari on iPhone").querySelector("time")!.textContent;
    const before = time();
    expect(before).toBe(ago(sessions[1].lastSeenAt));
    await vi.advanceTimersByTimeAsync(2 * 3600_000);
    expect(time()).toBe(ago(sessions[1].lastSeenAt));
    expect(time()).not.toBe(before);
  } finally {
    vi.useRealTimers();
  }
});

test("relative times catch up as soon as the tab is in view again", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "Date"] });
  const state = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
  try {
    sessions = [sessionRow("s0", true), { ...sessionRow("s1"), userAgent: safari, lastSeenAt: ago_(3 * 3600_000) }];
    render(Page);
    for (let i = 0; i < 5; i++) await vi.advanceTimersByTimeAsync(0);
    const time = () => rowOf("Safari on iPhone").querySelector("time")!.textContent;
    const before = time();
    // Hidden: the minute's ticks don't move it.
    await vi.advanceTimersByTimeAsync(2 * 3600_000 + 59_000);
    expect(time()).toBe(before);
    state.mockReturnValue("visible");
    document.dispatchEvent(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(0);
    expect(time()).toBe(ago(sessions[1].lastSeenAt));
    expect(time()).not.toBe(before);
  } finally {
    state.mockRestore();
    vi.useRealTimers();
  }
});
