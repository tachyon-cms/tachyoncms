// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { goto } from "$app/navigation";
import { zonedTime } from "#lib/edit/state.ts";
import { browserZone } from "#lib/fields/dates.ts";
import Compare from "#lib/history/Compare.svelte";
import type { DiffRow } from "#lib/history/diff.ts";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import { page } from "../../../../test-page.svelte.ts";
import History from "./+page.svelte";
import GlobalHistory from "../../../../globals/[slug]/history/+page.svelte";

vi.mock("$app/state", async () => ({ page: (await import("../../../../test-page.svelte.ts")).page }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": status >= 400 ? "application/problem+json" : "application/json" } });
const hoursAgo = (h: number) => new Date(Date.now() - h * 3600_000).toISOString();
const entry: SchemaEntry = {
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    admin: { useAsTitle: "title" },
    versions: { drafts: true },
    fields: [
      { name: "title", type: "text" },
      { name: "body", type: "richText" },
    ],
  },
};
const site: SchemaEntry = {
  id: "site",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "site", kind: "global", labels: { singular: "Site settings", plural: "Site settings" }, versions: { drafts: true }, fields: [{ name: "title", type: "text" }] },
};
const version = (id: string, kind: "draft" | "published", h: number, name: string | null, by = "u-ana") => ({
  id,
  kind,
  createdAt: hoursAgo(h),
  createdBy: by,
  createdByName: name,
  createdByGone: false,
});
const v3 = version("v3", "draft", 2, "Ana");
const v2 = version("v2", "published", 26, "Me", "u-me");
const v1 = version("v1", "draft", 50, "Ana");
const doc = { id: "a1", title: "Spring sale", status: "published", updatedAt: hoursAgo(1) };
let access: Record<string, unknown>;
// Answers by method and path; the versions list by page, the diff by its sides.
let pages: Record<number, unknown>;
let changes: unknown[];
let answers: Record<string, () => Response>;
const calls = () => vi.mocked(fetch).mock.calls.map((c) => String(c[0]).replace(/^https?:\/\/[^/]+/, ""));
const diffs = () => calls().filter((c) => c.includes("/diff?"));

beforeEach(() => {
  page.params = { slug: "posts", id: "a1" };
  page.url = new URL("https://cms.test/admin/collections/posts/a1/history/");
  session.schemas = [entry, site];
  session.me = { id: "u-me", email: "me@x.test", role: "admin" };
  session.access = { collections: { posts: { read: true, readVersions: true, readDrafts: true } as never }, globals: { site: { read: true, readVersions: true, readDrafts: true } as never }, schemas: false, users: false };
  access = { update: true, readVersions: true, readDrafts: true, fields: { title: { read: true }, body: { read: true } } };
  pages = { 1: { docs: [v3, v2, v1], limit: 20, page: 1, hasNextPage: false, totalDocs: 3 } };
  changes = [{ path: "title", op: "changed", before: "Spring sale", after: "Spring sale 2027", rowId: null }];
  answers = {};
  vi.mocked(goto).mockClear();
  vi.stubGlobal("matchMedia", (q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: string) => {
      const url = new URL(input, "https://cms.test");
      const path = url.pathname;
      if (answers[path]) return answers[path]();
      if (path.endsWith("/access")) return json(access);
      if (path.endsWith("/versions")) return json(pages[Number(url.searchParams.get("page") ?? 1)]);
      if (path.endsWith("/diff")) return json({ from: url.searchParams.get("from"), to: url.searchParams.get("to"), changes });
      if (/\/versions\/[^/]+$/.test(path)) return json({ ...v3, id: path.split("/").at(-1), data: doc });
      return json(path.startsWith("/api/globals/") ? { title: "My site", updatedAt: hoursAgo(1) } : doc);
    }),
  );
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
  session.me = null;
});

const radio = (name: RegExp | string) => screen.findByRole("radio", { name });

test("versions newest first with who and when", async () => {
  render(History);
  expect((await screen.findByRole("heading", { level: 1 })).textContent).toBe("History of “Spring sale”");
  expect(screen.getByRole("link", { name: "Back to “Spring sale”" }).getAttribute("href")).toBe("/admin/collections/posts/a1/");
  const group = await screen.findByRole("radiogroup", { name: "Versions" });
  const rows = await within(group).findAllByRole("radio");
  expect(rows.map((r) => r.closest("label")?.querySelector("[title]")?.textContent)).toEqual([
    undefined,
    undefined,
    "Draft · Ana · 2h ago",
    "Published · You · yesterday",
    "Draft · Ana · 2d ago",
  ]);
  expect(rows.map((r) => r.closest("label")?.textContent?.trim()).slice(0, 2)).toEqual(["Current draft", "Published (live)"]);
  // The full time, as a title and for a screen reader.
  const full = zonedTime(v3.createdAt, browserZone());
  const label = rows[2].closest("label")!;
  expect(label.querySelector("[title]")?.getAttribute("title")).toBe(full);
  expect(label.querySelector(".vh")?.textContent?.trim()).toBe(full);
  expect(screen.getByText("3 revisions")).toBeTruthy();
});

test("selecting a version compares it with the one before", async () => {
  render(History);
  // History opens on the newest version against the one before it.
  await vi.waitFor(() => expect(diffs()).toEqual(["/api/posts/a1/diff?from=v2&to=v3"]));
  expect(((await radio(/^Draft · Ana · 2h ago/)) as HTMLInputElement).checked).toBe(true);
  // The newer side's data labels the rows: read once.
  expect(calls()).toContain("/api/posts/a1/versions/v3");
  const row = await radio(/^Published · You/);
  row.focus();
  row.click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v1&to=v2"));
  // Focus stays in the list, so arrow keys keep moving; the live region says what changed.
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("1 change"));
  expect(document.activeElement).toBe(row);
});

test("the oldest on a page compares with the next page's first", async () => {
  pages = {
    1: { docs: [v3, v2], limit: 2, page: 1, hasNextPage: true, totalDocs: 3 },
    2: { docs: [v1], limit: 2, page: 2, hasNextPage: false },
  };
  render(History);
  (await radio(/^Published · You/)).click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v1&to=v2"));
  const order = calls();
  expect(order.findIndex((c) => c.includes("/versions?") && c.includes("page=2"))).toBeLessThan(order.lastIndexOf("/api/posts/a1/diff?from=v1&to=v2"));
  // Page 1's total stays while paging (P27).
  (screen.getByRole("button", { name: "Older" })).click();
  expect(await radio(/^Draft · Ana · 2d ago/)).toBeTruthy();
  expect(screen.getByText("3 revisions")).toBeTruthy();
  screen.getByRole("button", { name: "Newer" }).click();
  expect(await radio(/^Draft · Ana · 2h ago/)).toBeTruthy();
});

test("Current draft and Published (live) compare as D3 says", async () => {
  render(History);
  await vi.waitFor(() => expect(diffs()).toEqual(["/api/posts/a1/diff?from=v2&to=v3"]));
  // The draft against the newest version.
  (await radio("Current draft")).click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v3&to=draft"));
  expect(((await radio("Current draft")) as HTMLInputElement).checked).toBe(true);
  (await radio("Published (live)")).click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=draft&to=published"));
  expect(((await radio("Published (live)")) as HTMLInputElement).checked).toBe(true);
});

test("without drafts or a published copy the fixed rows go", async () => {
  access = { ...access, readDrafts: false };
  render(History);
  await radio(/^Draft · Ana · 2h ago/);
  expect(screen.queryByRole("radio", { name: "Current draft" })).toBeNull();
  expect(screen.queryByRole("radio", { name: "Published (live)" })).toBeNull();
  // The newest version opens, against the one before it.
  await vi.waitFor(() => expect(diffs()).toEqual(["/api/posts/a1/diff?from=v2&to=v3"]));
});

test("the selects refetch and the list follows with", async () => {
  render(History);
  const compare = (await screen.findByRole("combobox", { name: "Compare" })) as HTMLSelectElement;
  const withSide = screen.getByRole("combobox", { name: "with" }) as HTMLSelectElement;
  await vi.waitFor(() => expect(withSide.value).toBe("v3"));
  expect([...withSide.options].map((o) => o.text)).toEqual([
    "Current draft",
    "Published (live)",
    `Draft, ${zonedTime(v3.createdAt, browserZone())} by Ana`,
    `Published, ${zonedTime(v2.createdAt, browserZone())} by You`,
    `Draft, ${zonedTime(v1.createdAt, browserZone())} by Ana`,
  ]);
  expect(compare.value).toBe("v2");
  const heading = screen.getByRole("heading", { name: "Comparing" });
  // Opening moves no focus.
  expect(document.activeElement).not.toBe(heading);
  await fireEvent.change(withSide, { target: { value: "v1" } });
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v2&to=v1"));
  expect(((await radio(/^Draft · Ana · 2d ago/)) as HTMLInputElement).checked).toBe(true);
  await vi.waitFor(() => expect(document.activeElement).toBe(heading));
  heading.blur();
  await fireEvent.change(compare, { target: { value: "draft" } });
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=draft&to=v1"));
  await vi.waitFor(() => expect(document.activeElement).toBe(heading));
});

test("a diff table has a caption and hidden removed/added words", async () => {
  const para = (text: string) => ({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text }] }] });
  changes = [
    { path: "title", op: "changed", before: "Spring sale", after: "Spring sale 2027", rowId: null },
    { path: "body", op: "changed", before: para("save 40% on shoes"), after: para("save 35% on shoes"), rowId: null },
  ];
  render(History);
  const table = await screen.findByRole("table");
  expect(table.querySelector("caption")?.textContent).toBe(`Changes from Published, ${zonedTime(v2.createdAt, browserZone())} by You to Draft, ${zonedTime(v3.createdAt, browserZone())} by Ana`);
  const [title, body] = within(table).getAllByRole("row");
  expect(within(title).getByRole("rowheader").textContent).toBe("Title");
  expect(title.querySelector("del")?.textContent).toBe("removed: Spring sale");
  expect(title.querySelector("ins")?.textContent).toBe("added: Spring sale 2027");
  expect(title.querySelector("del .vh")?.textContent).toBe("removed: ");
  expect(body.querySelector("td")?.textContent).toBe("save removed: 40%added: 35% on shoes");
});

test("No differences", async () => {
  changes = [];
  render(History);
  // Said in the comparison, and read out.
  expect(await screen.findByText("No differences", { selector: "p:not([role])" })).toBeTruthy();
  expect(screen.getByRole("status").textContent).toBe("No differences");
  expect(screen.queryByRole("table")).toBeNull();
});

test("a long side and long JSON get their own views", () => {
  const rows: DiffRow[] = [
    { label: "Body", known: true, op: "changed", kind: "rich", before: "old words", after: "new words", parts: null },
    { label: "Data", known: true, op: "changed", kind: "json", before: "{…", after: "{…", full: { before: '{"a":1}', after: '{"a":2}' } },
    { label: "gone.field", known: false, op: "removed", kind: "value", before: "x", after: "—" },
  ];
  render(Compare, { rows, caption: "Changes from A to B" });
  expect(screen.getByText("Too long to compare word by word.")).toBeTruthy();
  expect(screen.getByText(/old words/, { selector: "del" }).closest("pre")).toBeTruthy();
  expect(screen.getByText(/new words/, { selector: "ins" }).closest("pre")).toBeTruthy();
  screen.getByRole("button", { name: "Show all" }).click();
  return vi.waitFor(() => {
    expect(screen.getByText('{"a":2}', { selector: "code" })).toBeTruthy();
    // A field the schema no longer has shows its path in code type.
    expect(screen.getByRole("rowheader", { name: "gone.field" }).querySelector("code")).toBeTruthy();
  });
});

test("without readVersions the screen refuses and fetches nothing", async () => {
  access = { ...access, readVersions: false };
  render(History);
  expect(await screen.findByText("You can't see this document's history.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Back to “Spring sale”" }).getAttribute("href")).toBe("/admin/collections/posts/a1/");
  expect(calls().filter((c) => c.includes("/versions") || c.includes("/diff"))).toEqual([]);
});

test("No revisions yet.", async () => {
  pages = { 1: { docs: [], limit: 20, page: 1, hasNextPage: false, totalDocs: 0 } };
  render(History);
  expect(await screen.findByText("No revisions yet.")).toBeTruthy();
  expect(diffs()).toEqual([]);
});

test("a failed versions read shows the error with Retry", async () => {
  let fail = true;
  answers["/api/posts/a1/versions"] = () => (fail ? json({ title: "Server error", status: 500, detail: "The database is down." }, 500) : json(pages[1]));
  render(History);
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("The database is down.");
  fail = false;
  within(alert).getByRole("button", { name: "Try again" }).click();
  expect(await radio(/^Draft · Ana · 2h ago/)).toBeTruthy();
});

test("a global's history uses the global paths", async () => {
  page.params = { slug: "site" };
  page.url = new URL("https://cms.test/admin/globals/site/history/");
  render(GlobalHistory);
  expect((await screen.findByRole("heading", { level: 1 })).textContent).toBe("History of “Site settings”");
  expect(screen.getByRole("link", { name: "Back to Site settings" }).getAttribute("href")).toBe("/admin/globals/site/");
  await vi.waitFor(() => expect(calls().some((c) => c.startsWith("/api/globals/site/versions?"))).toBe(true));
  await vi.waitFor(() => expect(diffs()[0]).toMatch(/^\/api\/globals\/site\/diff\?/));
});

test("narrow screens get a select", async () => {
  vi.stubGlobal("matchMedia", (q: string) => ({ matches: q.includes("959px"), media: q, addEventListener() {}, removeEventListener() {} }));
  render(History);
  const list = (await screen.findByRole("combobox", { name: "Versions" })) as HTMLSelectElement;
  expect(screen.queryByRole("radiogroup")).toBeNull();
  await vi.waitFor(() => expect(list.value).toBe("v3"));
  await fireEvent.change(list, { target: { value: "v2" } });
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v1&to=v2"));
  // A pick in the list, like the radios, leaves focus where it is.
  expect(document.activeElement).not.toBe(screen.getByRole("heading", { name: "Comparing" }));
});

test("the oldest of all is shown on its own, and said", async () => {
  render(History);
  (await radio(/^Draft · Ana · 2d ago/)).click();
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("The first revision."));
  // The Compare select claims no side; nothing is fetched to compare.
  expect((screen.getByRole("combobox", { name: "Compare" }) as HTMLSelectElement).value).toBe("");
  expect(diffs()).toEqual(["/api/posts/a1/diff?from=v2&to=v3"]);
  expect(screen.queryByRole("table")).toBeNull();
});

const restoreButton = async () => (await screen.findAllByRole("button", { name: "Restore this version" }))[0];
const openRestore = async () => {
  render(History);
  await screen.findByRole("table");
  (await restoreButton()).click();
  return screen.findByRole("dialog");
};
const restoreCalls = () => vi.mocked(fetch).mock.calls.filter((c) => String(c[0]).endsWith("/versions/v3/restore"));

test("the drafts confirm says it doesn't publish", async () => {
  const dialog = await openRestore();
  const time = zonedTime(v3.createdAt, browserZone());
  expect(within(dialog).getByRole("heading").textContent).toBe("Restore this version?");
  expect(dialog.textContent).toContain(`This copies the version from ${time} into the draft. Nothing changes on the site until you publish.`);
  expect(dialog.textContent).not.toContain("Fields you can't edit keep their current values.");
  expect(within(dialog).getByRole("button", { name: "Restore to draft" })).toBeTruthy();
  within(dialog).getByRole("button", { name: "Cancel" }).click();
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(restoreCalls()).toEqual([]);
});

test("the no-drafts confirm says it's live at once", async () => {
  session.schemas = [{ ...entry, schema: { ...entry.schema, versions: {} } }, site];
  const dialog = await openRestore();
  const time = zonedTime(v3.createdAt, browserZone());
  expect(dialog.textContent).toContain(`This replaces the document with the version from ${time}. The change is live at once.`);
  expect(within(dialog).getByRole("button", { name: "Restore" })).toBeTruthy();
  expect(within(dialog).queryByRole("button", { name: "Restore to draft" })).toBeNull();
});

test("unwritable fields add their line", async () => {
  access = { ...access, fields: { title: { read: true, update: false }, body: { read: true, update: true } } };
  const dialog = await openRestore();
  expect(dialog.textContent).toContain("Fields you can't edit keep their current values.");
});

test("success lands on the edit screen with the banner text", async () => {
  const dialog = await openRestore();
  within(dialog).getByRole("button", { name: "Restore to draft" }).click();
  const time = zonedTime(v3.createdAt, browserZone());
  await vi.waitFor(() =>
    expect(goto).toHaveBeenCalledWith("/admin/collections/posts/a1/", { state: { restored: `Restored the version from ${time}. It's in the draft; publish when you're ready.` } }),
  );
  const [, init] = restoreCalls()[0] as [string, RequestInit];
  expect(init.method).toBe("POST");
  // History holds no lock: the server refuses while someone else edits [B11].
  expect(new Headers(init.headers).get("tachyon-if-not-locked")).toBe("true");
});

test("a no-drafts restore says it's live", async () => {
  session.schemas = [{ ...entry, schema: { ...entry.schema, versions: {} } }, site];
  const dialog = await openRestore();
  within(dialog).getByRole("button", { name: "Restore" }).click();
  const time = zonedTime(v3.createdAt, browserZone());
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/collections/posts/a1/", { state: { restored: `Restored the version from ${time}. It's live.` } }));
});

test("a 423 names who is editing", async () => {
  let name: string | null = "Ana";
  answers["/api/posts/a1/versions/v3/restore"] = () => json({ title: "Locked", status: 423, code: "locked", lockedBy: { id: "u2", name } }, 423);
  const dialog = await openRestore();
  within(dialog).getByRole("button", { name: "Restore to draft" }).click();
  expect(await within(dialog).findByText("Ana is editing this. Restore when they're done, or take over first.")).toBeTruthy();
  expect(goto).not.toHaveBeenCalledWith("/admin/collections/posts/a1/", expect.anything());
  // A name the server withholds reads as "Someone".
  name = null;
  within(dialog).getByRole("button", { name: "Restore to draft" }).click();
  expect(await within(dialog).findByText("Someone is editing this. Restore when they're done, or take over first.")).toBeTruthy();
});

test("a 409 shows the server's sentence and Try again", async () => {
  let fail = true;
  answers["/api/posts/a1/versions/v3/restore"] = () =>
    fail ? json({ title: "Conflict", status: 409, detail: "Another post took this slug while restoring. Try again." }, 409) : json(doc);
  const dialog = await openRestore();
  within(dialog).getByRole("button", { name: "Restore to draft" }).click();
  expect(await within(dialog).findByText("Another post took this slug while restoring. Try again.")).toBeTruthy();
  fail = false;
  within(dialog).getByRole("button", { name: "Try again" }).click();
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/collections/posts/a1/", expect.anything()));
  expect(restoreCalls()).toHaveLength(2);
});

test("a 422 opens the refusal with errors at their fields", async () => {
  answers["/api/posts/a1/versions/v3/restore"] = () =>
    json({ title: "Invalid", status: 422, code: "invalid", errors: [{ path: "title", message: "the draft: This field is required." }] }, 422);
  const dialog = await openRestore();
  within(dialog).getByRole("button", { name: "Restore to draft" }).click();
  const why = await screen.findByRole("dialog", { name: "Spring sale" });
  const item = within(why).getByRole("listitem");
  expect(item.querySelector(".field")?.textContent).toBe("Title");
  expect(item.querySelector(".tag")?.textContent).toBe("Draft");
  expect(item.querySelector(".message")?.textContent).toBe("This field is required.");
  // A live document has no Trash view to open (P24).
  expect(within(why).queryByRole("button", { name: "Open read only" })).toBeNull();
  expect(screen.queryByRole("dialog", { name: "Restore this version?" })).toBeNull();
});

test("the oldest version shows read only with the right heading", async () => {
  pages = { 1: { docs: [v3, v2, v1], limit: 20, page: 1, hasNextPage: false, totalDocs: 100 } };
  session.schemas = [{ ...entry, schema: { ...entry.schema, versions: { drafts: true, maxVersions: 100 } } }, site];
  render(History);
  (await radio(/^Draft · Ana · 2d ago/)).click();
  const text = "The oldest revision kept. Older ones were removed after 100.";
  expect(await screen.findByRole("heading", { name: text })).toBeTruthy();
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe(text));
  // The version's own values, nothing to type into.
  const title = (await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement;
  expect(title.value).toBe("Spring sale");
  expect(title.readOnly).toBe(true);
  expect(calls()).toContain("/api/posts/a1/versions/v1");
  // It can still be restored.
  expect((await restoreButton()).hasAttribute("disabled")).toBe(false);
});

test("an unset maxVersions counts as 100, and page 1's total survives paging", async () => {
  for (const [count, text] of [
    [100, "The oldest revision kept. Older ones were removed after 100."],
    [7, "The first revision."],
  ] as const) {
    pages = {
      1: { docs: [v3, v2], limit: 2, page: 1, hasNextPage: true, totalDocs: count },
      2: { docs: [v1], limit: 2, page: 2, hasNextPage: false },
    };
    render(History);
    await screen.findByRole("table");
    screen.getByRole("button", { name: "Older" }).click();
    (await radio(/^Draft · Ana · 2d ago/)).click();
    expect(await screen.findByRole("heading", { name: text })).toBeTruthy();
    cleanup();
  }
});

test("a count past a lowered maxVersions still reads as pruned", async () => {
  pages = { 1: { docs: [v3, v2, v1], limit: 20, page: 1, hasNextPage: false, totalDocs: 12 } };
  session.schemas = [{ ...entry, schema: { ...entry.schema, versions: { drafts: true, maxVersions: 10 } } }, site];
  render(History);
  (await radio(/^Draft · Ana · 2d ago/)).click();
  expect(await screen.findByRole("heading", { name: "The oldest revision kept. Older ones were removed after 10." })).toBeTruthy();
});

test("a restore that landed can't be sent again when the move fails", async () => {
  vi.mocked(goto).mockRejectedValueOnce(new Error("navigation failed"));
  const dialog = await openRestore();
  within(dialog).getByRole("button", { name: "Restore to draft" }).click();
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  for (const b of screen.getAllByRole("button", { name: "Restore this version" })) expect(b.hasAttribute("disabled")).toBe(true);
  expect(restoreCalls()).toHaveLength(1);
});

test("changing with while the oldest shows pairs it with the one before, and focus follows", async () => {
  render(History);
  (await radio(/^Draft · Ana · 2d ago/)).click();
  await screen.findByRole("heading", { name: "The first revision." });
  const heading = screen.getByRole("heading", { name: "Comparing" });
  expect(document.activeElement).not.toBe(heading);
  await fireEvent.change(screen.getByRole("combobox", { name: "with" }), { target: { value: "v2" } });
  // v2 isn't the oldest: it's compared with v1, not shown alone (B4).
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v1&to=v2"));
  expect((screen.getByRole("combobox", { name: "Compare" }) as HTMLSelectElement).value).toBe("v1");
  await screen.findByRole("table");
  expect(screen.queryByRole("heading", { name: "The first revision." })).toBeNull();
  await vi.waitFor(() => expect(document.activeElement).toBe(heading));
  // Said once: a later pick in the list leaves focus there.
  heading.blur();
  const row = await radio(/^Draft · Ana · 2h ago/);
  row.focus();
  row.click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v2&to=v3"));
  await screen.findByRole("table");
  expect(document.activeElement).toBe(row);
});

test("a global without drafts names itself in the confirm", async () => {
  page.params = { slug: "site" };
  page.url = new URL("https://cms.test/admin/globals/site/history/");
  session.schemas = [entry, { ...site, schema: { ...site.schema, versions: {} } }];
  render(GlobalHistory);
  await screen.findByRole("table");
  (await restoreButton()).click();
  const dialog = await screen.findByRole("dialog");
  const time = zonedTime(v3.createdAt, browserZone());
  expect(dialog.textContent).toContain(`This replaces Site settings with the version from ${time}. The change is live at once.`);
  expect(within(dialog).getByRole("button", { name: "Restore" })).toBeTruthy();
});

test("Restore is hidden without update, and off for the current draft", async () => {
  render(History);
  await screen.findByRole("table");
  (await radio("Current draft")).click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v3&to=draft"));
  expect((await restoreButton()).hasAttribute("disabled")).toBe(true);
  cleanup();
  access = { ...access, update: false };
  render(History);
  await screen.findByRole("table");
  expect(screen.queryByRole("button", { name: "Restore this version" })).toBeNull();
});

const paged = () => {
  pages = {
    1: { docs: [v3, v2], limit: 2, page: 1, hasNextPage: true, totalDocs: 3 },
    2: { docs: [v1], limit: 2, page: 2, hasNextPage: false },
  };
};

test("the list follows with onto another loaded page", async () => {
  paged();
  render(History);
  (await radio(/^Published · You/)).click();
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/a1/diff?from=v1&to=v2"));
  await fireEvent.change(screen.getByRole("combobox", { name: "with" }), { target: { value: "v1" } });
  expect(((await radio(/^Draft · Ana · 2d ago/)) as HTMLInputElement).checked).toBe(true);
  expect(screen.getByRole("button", { name: "Newer" })).toBeTruthy();
});

test("a failed page read says so beside the list, and Retry reads that page", async () => {
  paged();
  let fail = true;
  const versions = "/api/posts/a1/versions";
  answers[versions] = () => (fail && calls().at(-1)?.includes("page=2") ? json({ title: "Server error", status: 500, detail: "The database is down." }, 500) : json(pages[1]));
  render(History);
  await screen.findByRole("table");
  screen.getByRole("button", { name: "Older" }).click();
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("The database is down.");
  // The comparison stays.
  expect(screen.getByRole("table")).toBeTruthy();
  fail = false;
  delete answers[versions];
  within(alert).getByRole("button", { name: "Try again" }).click();
  expect(await radio(/^Draft · Ana · 2d ago/)).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
});

test("a page read from an earlier load never lands in the next one", async () => {
  paged();
  let release = () => {};
  render(History);
  await screen.findByRole("table");
  // Page 2 of a1 hangs until the screen has moved to b1.
  const held = new Promise<Response>((done) => (release = () => done(json({ docs: [version("old", "draft", 99, "Ghost")], limit: 2, page: 2, hasNextPage: false }))));
  answers["/api/posts/a1/versions"] = () => held as unknown as Response;
  screen.getByRole("button", { name: "Older" }).click();
  await vi.waitFor(() => expect(calls().some((c) => c.startsWith("/api/posts/a1/versions?") && c.includes("page=2"))).toBe(true));
  page.params = { slug: "posts", id: "b1" };
  // b1 is open, its comparison in place, before a1's page 2 answers.
  await vi.waitFor(() => expect(diffs().at(-1)).toBe("/api/posts/b1/diff?from=v2&to=v3"));
  await screen.findByRole("table");
  release();
  await new Promise((r) => setTimeout(r, 20));
  expect(screen.queryByRole("radio", { name: /Ghost/ })).toBeNull();
  expect(screen.queryByRole("button", { name: "Newer" })).toBeNull();
  expect(((await radio(/^Draft · Ana · 2h ago/)) as HTMLInputElement).checked).toBe(true);
});
