// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import text from "#lib/i18n/account.json";
import { addText } from "#lib/i18n/t.ts";
import { beforeNavigate } from "$app/navigation";
import { reSignIn, session, type Access, type SchemaEntry } from "#lib/session.svelte.ts";
import type { KeyInfo } from "#lib/users/sessions.ts";
import Page from "./+page.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/account/keys/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

addText(text); // the layout's text; the page renders inside it
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const problem = (status: number, body: Record<string, unknown>) =>
  new Response(JSON.stringify({ status, title: "Refused", ...body }), { status, headers: { "content-type": "application/problem+json" } });
const at = "2026-12-20T10:00:00Z";
const key = (name: string, scopes: string[], expiresAt: string | null = null): KeyInfo => ({
  id: name,
  name,
  prefix: name.toLowerCase().replace(/\W/g, "").slice(0, 8),
  scopes,
  expiresAt,
  lastUsedAt: null,
  createdAt: at,
});
const entry = (slug: string, schema: Partial<SchemaEntry["schema"]> = {}, builtin = false): SchemaEntry => ({
  id: slug,
  schemaVersion: 1,
  builtin,
  dataOnly: [],
  schema: { slug, fields: [], labels: { singular: slug[0]!.toUpperCase() + slug.slice(1, -1), plural: slug[0]!.toUpperCase() + slug.slice(1) }, ...schema },
});
const schemas = [
  entry("pages"),
  entry("posts", { versions: { drafts: true } }),
  entry("site", { kind: "global", labels: { singular: "Site", plural: "Site" } }),
  entry("hero", { kind: "block" }),
  entry("users", {}, true),
  entry("folders", {}, true),
];
const access = (users: boolean): Access => ({
  collections: { pages: { read: true }, posts: { read: true }, users: { read: true }, folders: { read: true } },
  globals: { site: { read: true } },
  schemas: false,
  users,
});

let keys: KeyInfo[] = [];
// Made up here and never printed: assertions compare it, they don't show it.
const SECRET = "tcy_deploy01_notarealsecretvalue";
let create: (body: Record<string, unknown>) => Response | Promise<Response> = (b) => json({ ...key(String(b.name), b.scopes as string[]), key: SECRET }, 201);
const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/auth/keys" && init?.method === "POST") return create(JSON.parse(String(init.body)));
  if (path === "/api/auth/keys") return json({ docs: keys });
  if (path === "/api/auth/me") return me();
  if (path === "/api/auth/login") return json({ user: session.me });
  throw new Error(`unexpected ${url}`);
});
let me = () => json(session.me);
const ofKeys = (url: string) => new URL(url, "https://cms.test").pathname === "/api/auth/keys";
const lists = () => fetchMock.mock.calls.filter(([u, i]) => ofKeys(u) && i?.method !== "POST").length;
const sent = () => fetchMock.mock.calls.filter(([u, i]) => ofKeys(u) && i?.method === "POST").map(([, i]) => JSON.parse(String(i!.body)) as Record<string, unknown>);

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: vi.fn(async () => {}) } });
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Object.assign(session, { me: { id: "u1", email: "a@example.com", role: "editor" }, schemas, access: access(false) });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.unstubAllGlobals();
  keys = [];
  me = () => json(session.me);
  session.expired = false;
  create = (b) => json({ ...key(String(b.name), b.scopes as string[]), key: SECRET }, 201);
});

async function openForm() {
  render(Page);
  const opener = (await screen.findByRole("button", { name: "Add key" })) as HTMLButtonElement;
  await waitFor(() => expect(opener.disabled).toBe(false)); // not while the list loads
  await fireEvent.click(opener);
  return screen.getByRole("dialog", { name: "Add an API key" });
}
const box = (dialog: HTMLElement, name: string) => within(dialog).getByRole("checkbox", { name }) as HTMLInputElement;
const describedBy = (el: Element) =>
  (el.getAttribute("aria-describedby") ?? "")
    .split(" ")
    .map((id) => document.getElementById(id)?.textContent ?? "")
    .join(" ");

test("the list shows scopes in words, expired rows keep only Revoke", async () => {
  keys = [
    key("Website build", ["posts:read", "pages:read"], "2099-03-22T00:00:00Z"),
    key("Old deploy", ["*:write"], "2020-01-01T00:00:00Z"),
    key("Root", ["admin", "gone:publish"]),
  ];
  render(Page);
  const table = await screen.findByRole("region", { name: "API keys" });
  const row = (name: string) => within(table).getByText(name).closest("tr")!;
  expect(within(row("Website build")).getByText("Posts: read · Pages: read")).toBeTruthy();
  expect(within(row("Website build")).getByText("tcy_websiteb_…")).toBeTruthy();
  expect(within(row("Old deploy")).getByText("All content: write")).toBeTruthy();
  expect(within(row("Old deploy")).getByText("Expired")).toBeTruthy();
  expect(within(row("Root")).getByText("Everything you can do")).toBeTruthy();
  expect(within(row("Root")).getByText("Never")).toBeTruthy();
  expect(within(row("Root")).getByText("Never used")).toBeTruthy();
  // Rotate and Revoke arrive with 6.4; an expired key never gets Rotate.
  expect(within(table).queryByRole("button", { name: /Rotate/ })).toBeNull();
});

test("the empty list says what keys are for", async () => {
  render(Page);
  expect(await screen.findByText("No API keys yet. Add one for a build script or a server that reads your content.")).toBeTruthy();
  expect(screen.queryByRole("region", { name: "API keys" })).toBeNull();
});

test("a key-signed caller sees the server's 403 sentence, not the empty list (D13)", async () => {
  const sentence = "Manage API keys from a signed-in session, not with another key.";
  fetchMock.mockImplementationOnce(async () => problem(403, { detail: sentence }));
  render(Page);
  expect(await screen.findByText(sentence, { selector: ".banner p" })).toBeTruthy();
  expect(screen.queryByText("No API keys yet. Add one for a build script or a server that reads your content.")).toBeNull();
  expect(screen.queryByText("Loading your keys…")).toBeNull();
});

test("the rows are all content, then what you can read in sidebar order, without blocks, users or folders", async () => {
  const dialog = await openForm();
  const heads = within(dialog)
    .getAllByRole("rowheader")
    .map((h) => h.textContent);
  expect(heads).toEqual(["All content (and any added later)", "Pages", "Posts", "Site"]);
  // Pages has no drafts: no Read drafts, Publish or Share links to tick.
  expect(within(dialog).queryByRole("checkbox", { name: "Pages Publish" })).toBeNull();
  expect(box(dialog, "Pages Write")).toBeTruthy();
  expect(box(dialog, "Posts Share links")).toBeTruthy();
  expect((within(dialog).getByRole("combobox", { name: "Expires" }) as HTMLSelectElement).value).toBe("90");
});

test("implied ticks show ticked and disabled", async () => {
  const dialog = await openForm();
  await fireEvent.click(box(dialog, "Posts Write"));
  for (const name of ["Posts Read", "Posts Read drafts"]) {
    expect(box(dialog, name).checked).toBe(true);
    expect(box(dialog, name).disabled).toBe(true);
    expect(describedBy(box(dialog, name))).toContain("already included by another tick");
  }
  expect(box(dialog, "Posts Publish").checked).toBe(false);
  // A tick on All content covers that column everywhere.
  await fireEvent.click(box(dialog, "All content (and any added later) Read"));
  expect(box(dialog, "Pages Read").disabled).toBe(true);
  expect(box(dialog, "Pages Read").checked).toBe(true);

  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Website build" } });
  await fireEvent.change(within(dialog).getByRole("combobox", { name: "Expires" }), { target: { value: "never" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  // Only the widest goes, and never means no expiresAt at all.
  await waitFor(() => expect(sent()).toEqual([{ name: "Website build", scopes: ["*:read", "posts:write"] }]));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Add an API key" })).toBeNull());
});

test("column descriptions are exact", async () => {
  const dialog = await openForm();
  const about = {
    Read: "published content",
    "Read drafts": "published and draft content",
    Write: "create, change and delete, with drafts and versions; not publish",
    Publish: "publish, unpublish and schedule only; it can't read, so tick Read too if the script needs to",
    "Share links": "read published and draft content, and make and end share links",
  };
  for (const [column, words] of Object.entries(about)) {
    expect(within(dialog).getByText(`${column}: ${words}`)).toBeTruthy();
    expect(describedBy(box(dialog, `Posts ${column}`))).toContain(words);
  }
});

test("no tick and no admin is refused before sending", async () => {
  const dialog = await openForm();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Deploy" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  const group = within(dialog).getByRole("group", { name: "What can it do?" });
  expect(describedBy(group)).toContain("Pick at least one thing this key can do.");
  expect(sent()).toEqual([]);
});

test("the admin choice shows only for user managers", async () => {
  let dialog = await openForm();
  expect(within(dialog).queryByRole("radio")).toBeNull();
  cleanup();

  session.access = access(true);
  dialog = await openForm();
  const everything = within(dialog).getByRole("radio", { name: "Everything you can do, including content types and people" });
  expect((within(dialog).getByRole("radio", { name: "Only what's ticked below" }) as HTMLInputElement).checked).toBe(true);
  await fireEvent.click(everything);
  expect(describedBy(everything)).toContain("Anyone holding this key can do everything you can. Prefer the ticks for a script.");
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Ops" } });
  const before = Date.now();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  await waitFor(() => expect(sent()).toHaveLength(1));
  const [body] = sent();
  expect(body!.scopes).toEqual(["admin"]);
  // The default: 90 days from now.
  const days = (Date.parse(String(body!.expiresAt)) - before) / 86_400_000;
  expect(days).toBeGreaterThan(89.99);
  expect(days).toBeLessThan(90.01);
});

test("422 errors land on name, scopes and expiresAt", async () => {
  create = () =>
    problem(422, {
      errors: [
        { path: "name", message: "is required" },
        { path: "scopes", message: "unknown scope" },
        { path: "expiresAt", message: "must be in the future" },
      ],
    });
  const dialog = await openForm();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "X" } });
  await fireEvent.click(box(dialog, "Pages Read"));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  const name = within(dialog).getByRole("textbox", { name: "Name" });
  await waitFor(() => expect(name.getAttribute("aria-invalid")).toBe("true"));
  expect(describedBy(name)).toContain("is required");
  expect(describedBy(within(dialog).getByRole("group", { name: "What can it do?" }))).toContain("unknown scope");
  const expires = within(dialog).getByRole("combobox", { name: "Expires" });
  expect(expires.getAttribute("aria-invalid")).toBe("true");
  expect(describedBy(expires)).toContain("must be in the future");
  // The summary at the top links to each.
  expect(within(dialog).getByRole("link", { name: "Name: is required" })).toBeTruthy();
});

test("a date that has passed is refused before sending", async () => {
  const dialog = await openForm();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Old" } });
  await fireEvent.click(box(dialog, "Pages Read"));
  await fireEvent.change(within(dialog).getByRole("combobox", { name: "Expires" }), { target: { value: "date" } });
  await fireEvent.input(within(dialog).getByLabelText("Date"), { target: { value: "2020-01-01" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  expect(describedBy(within(dialog).getByLabelText("Date"))).toContain("Pick a date that hasn't passed yet.");
  expect(sent()).toEqual([]);
});

test("a refused admin key says the server's sentence in the dialog", async () => {
  session.access = access(true);
  create = () => problem(403, { detail: "Only a role that can manage users can make a key with the admin scope." });
  const dialog = await openForm();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Ops" } });
  await fireEvent.click(within(dialog).getByRole("radio", { name: /^Everything you can do/ }));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  const sentence = await within(dialog).findByText("Only a role that can manage users can make a key with the admin scope.");
  // Focus goes to the refusal, not left on the button that was disabled while sending.
  await waitFor(() => expect(document.activeElement).not.toBe(document.body));
  expect(document.activeElement?.contains(sentence)).toBe(true);
});

test("the scopes error's summary link focuses a box you can tick, and the grid is named apart from its legend", async () => {
  const dialog = await openForm();
  expect(within(dialog).getByRole("region", { name: "Content and what the key can do" })).toBeTruthy();
  // Read drafts on All content makes its Read implied, so the first box is disabled.
  await fireEvent.click(box(dialog, "All content (and any added later) Read drafts"));
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "X" } });
  create = () => problem(422, { errors: [{ path: "scopes", message: "unknown scope" }] });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  const link = await within(dialog).findByRole("link", { name: "What can it do?: unknown scope" });
  await fireEvent.click(link);
  expect(document.activeElement).toBe(box(dialog, "All content (and any added later) Read drafts"));
  expect(box(dialog, "All content (and any added later) Read").disabled).toBe(true);
});

test("Cancel and a made key give focus back to Add key, and the list reads the new key", async () => {
  render(Page);
  const opener = (await screen.findByRole("button", { name: "Add key" })) as HTMLButtonElement;
  await waitFor(() => expect(opener.disabled).toBe(false)); // not while the list loads
  await fireEvent.click(opener);
  let dialog = screen.getByRole("dialog", { name: "Add an API key" });
  // jsdom's dialog doesn't move focus, so the form takes it here as a browser's would.
  within(dialog).getByRole("textbox", { name: "Name" }).focus();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(document.activeElement).toBe(opener));

  await fireEvent.click(opener);
  dialog = screen.getByRole("dialog", { name: "Add an API key" });
  const name = within(dialog).getByRole("textbox", { name: "Name" });
  name.focus();
  await fireEvent.input(name, { target: { value: "Deploy" } });
  await fireEvent.click(box(dialog, "Pages Read"));
  keys = [key("Deploy", ["pages:read"])];
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
  // The secret dialog takes over from the form; focus comes back once it closes.
  const secret = await screen.findByRole("dialog", { name: "Copy your new key" });
  expect(screen.queryByRole("dialog", { name: "Add an API key" })).toBeNull();
  await fireEvent.click(within(secret).getByRole("button", { name: "I've copied it" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  await waitFor(() => expect(document.activeElement).toBe(opener));
  expect(await within(await screen.findByRole("region", { name: "API keys" })).findByText("Pages: read")).toBeTruthy();
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("Added the key Deploy."));
});

async function fillAndAdd(dialog: HTMLElement, name = "Deploy") {
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: name } });
  await fireEvent.click(box(dialog, "Pages Read"));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add key" }));
}

test("closing empties and unmounts the input", async () => {
  const { container } = render(Page);
  const opener = (await screen.findByRole("button", { name: "Add key" })) as HTMLButtonElement;
  await waitFor(() => expect(opener.disabled).toBe(false));
  await fireEvent.click(opener);
  await fillAndAdd(screen.getByRole("dialog", { name: "Add an API key" }));
  const secret = await screen.findByRole("dialog", { name: "Copy your new key" });
  const input = within(secret).getByRole("textbox", { name: "Your new key" }) as HTMLInputElement;
  expect(input.value === SECRET).toBe(true);
  // The page behind is inert: what happened is said once the dialog has closed.
  const pageSaid = container.querySelector("p.vh[role=status]")!;
  expect(pageSaid.textContent).toBe("");
  await fireEvent.click(within(secret).getByRole("button", { name: "Copy" }));
  await fireEvent.click(await within(secret).findByRole("button", { name: "Close" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(screen.queryByRole("textbox", { name: "Your new key" })).toBeNull();
  // The markup (read, not parsed), and any field's value, which markup doesn't carry.
  const markup = (n: Node) => new XMLSerializer().serializeToString(n);
  expect(markup(container).includes(SECRET) || markup(document).includes(SECRET)).toBe(false);
  expect([...document.querySelectorAll("input")].some((i) => i.value.includes(SECRET))).toBe(false);
  expect(JSON.stringify(history.state ?? null).includes(SECRET)).toBe(false);
  expect(Object.values({ ...localStorage, ...sessionStorage }).some((v) => String(v).includes(SECRET))).toBe(false);
  await waitFor(() => expect(document.activeElement).toBe(opener));
  await waitFor(() => expect(pageSaid.textContent).toBe("Added the key Deploy."));
});

test("a lost create answer reloads the list and never resends", async () => {
  create = () => {
    throw new TypeError("Failed to fetch");
  };
  const dialog = await openForm();
  const before = lists();
  await fillAndAdd(dialog);
  const banner = await screen.findByRole("alert");
  expect(banner.textContent).toContain("The server didn't answer. Check your connection, then try again.");
  expect(banner.textContent).toContain("Your key may have been added anyway. Check the list below before you add it again: if it's there, its secret is lost.");
  await waitFor(() => expect(lists()).toBe(before + 1));
  expect(sent()).toHaveLength(1);
  // The form has gone, so the list it may be in can be read.
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("Add key sends once on a double click", async () => {
  let answer!: () => void;
  create = (b) => {
    const made = json({ ...key(String(b.name), b.scopes as string[]), key: SECRET }, 201);
    return new Promise((r) => (answer = () => r(made)));
  };
  const dialog = await openForm();
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Deploy" } });
  await fireEvent.click(box(dialog, "Pages Read"));
  // Submitted twice past the disabled button, so the form's and the page's own guards are what's tested.
  const form = dialog.querySelector("form")!;
  await fireEvent.submit(form);
  await fireEvent.submit(form);
  await waitFor(() => expect(sent()).toHaveLength(1));
  // Leaving while it's out would lose the answer and its secret: asked first.
  const ask = vi.fn(() => false);
  vi.stubGlobal("confirm", ask);
  const cancel = vi.fn();
  vi.mocked(beforeNavigate).mock.calls.at(-1)![0]({ type: "link", cancel } as unknown as Parameters<Parameters<typeof beforeNavigate>[0]>[0]);
  expect(cancel).toHaveBeenCalled();
  answer();
  await screen.findByRole("dialog", { name: "Copy your new key" });
  expect(sent()).toHaveLength(1);
});

test("the add form still refuses Escape and has no Close", async () => {
  const dialog = await openForm();
  const e = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(e);
  expect(e.defaultPrevented).toBe(true);
  expect(screen.getByRole("dialog", { name: "Add an API key" })).toBe(dialog);
  expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
});

test("leaving with the key shown asks first", async () => {
  type Nav = Parameters<Parameters<typeof beforeNavigate>[0]>[0];
  const guard = () => vi.mocked(beforeNavigate).mock.calls.at(-1)![0];
  const nav = (type = "link") => ({ type, cancel: vi.fn() }) as unknown as Nav & { cancel: ReturnType<typeof vi.fn> };
  const dialog = await openForm();
  let n = nav();
  guard()(n);
  expect(n.cancel).not.toHaveBeenCalled(); // nothing to lose yet
  await fillAndAdd(dialog);
  const secret = await screen.findByRole("dialog", { name: "Copy your new key" });
  const ask = vi.fn(() => false);
  vi.stubGlobal("confirm", ask);
  guard()((n = nav()));
  expect(ask).toHaveBeenCalledWith("Leave without copying your key? It won't be shown again.");
  expect(n.cancel).toHaveBeenCalled();
  // Closing the tab: the browser asks, in its own words.
  guard()((n = nav("leave")));
  expect(n.cancel).toHaveBeenCalled();
  await fireEvent.click(within(secret).getByRole("button", { name: "I've copied it" }));
  guard()((n = nav()));
  expect(n.cancel).not.toHaveBeenCalled();
});

test("a create held for re-sign-in is never sent once you've left the page", async () => {
  let posts = 0;
  create = (b) => (++posts === 1 ? problem(401, {}) : json({ ...key(String(b.name), b.scopes as string[]), key: SECRET }, 201));
  me = () => problem(401, {});
  const { unmount } = render(Page);
  const opener = (await screen.findByRole("button", { name: "Add key" })) as HTMLButtonElement;
  await waitFor(() => expect(opener.disabled).toBe(false));
  await fireEvent.click(opener);
  await fillAndAdd(screen.getByRole("dialog", { name: "Add an API key" }));
  await waitFor(() => expect(session.expired).toBe(true));
  // Held, the create was refused: leaving (Sign in again, say) loses nothing, so isn't stopped.
  for (const type of ["leave", "link"]) {
    const cancel = vi.fn();
    vi.mocked(beforeNavigate).mock.calls.at(-1)![0]({ type, cancel } as unknown as Parameters<Parameters<typeof beforeNavigate>[0]>[0]);
    expect(cancel).not.toHaveBeenCalled();
  }
  unmount();
  me = () => json(session.me);
  expect(await reSignIn("a@example.com", "pw")).toBe("same");
  await new Promise((r) => setTimeout(r, 20));
  expect(sent()).toHaveLength(1);
});

for (const [what, answer] of [
  ["a garbled 201", () => new Response("{not json", { status: 201, headers: { "content-type": "application/json" } })],
  ["a 201 without the key", () => json(key("Deploy", ["pages:read"]), 201)],
] as const) {
  test(`${what} reloads the list and says the key may have been added`, async () => {
    create = answer;
    const dialog = await openForm();
    const before = lists();
    await fillAndAdd(dialog);
    const banner = await screen.findByRole("alert");
    expect(banner.textContent).toContain("Your key may have been added anyway.");
    await waitFor(() => expect(lists()).toBe(before + 1));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("status").textContent).toBe("");
    expect(sent()).toHaveLength(1);
  });
}
