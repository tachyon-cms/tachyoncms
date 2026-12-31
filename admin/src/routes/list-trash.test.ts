// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { t } from "#lib/i18n/t.ts";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import { said } from "#lib/ui/announce.svelte.ts";
import { goto } from "$app/navigation";
import ListPage from "./collections/[slug]/+page.svelte";
import { page } from "./test-page.svelte.ts";

vi.mock("$app/state", async () => ({
  page: (await import("./test-page.svelte.ts")).page,
}));
vi.mock("$app/navigation", () => ({
  goto: vi.fn(),
  beforeNavigate: vi.fn(),
  afterNavigate: vi.fn(),
}));

const answer = (body: unknown, status = 200) =>
  new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
const entry = (drafts: boolean): SchemaEntry => ({
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    admin: { useAsTitle: "title" },
    versions: drafts ? { drafts: true } : undefined,
    fields: [{ name: "title", type: "text" }],
  },
});
const at = (search: string) =>
  (page.url = new URL(`https://cms.test/admin/collections/posts/${search}`));
// `Entry` types `fields` through its index signature; the server sends it beside the answers.
const as = (a: Record<string, boolean | "conditional">) => {
  session.access = {
    collections: {
      posts: { read: true, ...a, fields: { title: { read: true } } as never },
    },
    globals: {},
    schemas: false,
    users: false,
  };
};

const deletedAt = new Date(Date.now() - 3 * 3600_000).toISOString();
let bin: { id: string; title: string; deletedAt: string }[] = [];
// What the next trash list read answers instead of the bin, once.
let failNext: Response | undefined;
let emptied = 0;
const calls = () =>
  vi
    .mocked(fetch)
    .mock.calls.map(
      (c) =>
        `${(c[1] as RequestInit | undefined)?.method ?? "GET"} ${String(c[0])}`,
    );

beforeEach(() => {
  bin = [
    { id: "s1", title: "Spring sale", deletedAt },
    { id: "s2", title: "Old news", deletedAt },
    { id: "s3", title: "Draft idea", deletedAt },
  ];
  failNext = undefined;
  emptied = 0;
  at("");
  session.schemas = [entry(true)];
  as({ readDrafts: true, delete: true });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const method = init?.method ?? "GET";
      const path = url.split("?")[0];
      if (method === "POST" && /\/trash\/[^/]+\/restore$/.test(path)) {
        const id = decodeURIComponent(path.split("/")[4]);
        const doc = bin.find((d) => d.id === id)!;
        bin = bin.filter((d) => d.id !== id);
        return answer({ id, title: doc.title });
      }
      if (method === "DELETE" && path === "/api/posts/trash") {
        bin = [];
        return answer({ deleted: emptied });
      }
      if (method === "DELETE" && path.startsWith("/api/posts/trash/")) {
        const id = decodeURIComponent(path.split("/")[4]);
        bin = bin.filter((d) => d.id !== id);
        return answer(null, 204);
      }
      if (path === "/api/posts/trash") {
        if (url.includes("limit=1&"))
          return answer({ docs: [], totalDocs: bin.length });
        if (failNext) {
          const r = failNext;
          failNext = undefined;
          return r;
        }
        return answer({ docs: bin, totalDocs: bin.length, hasNextPage: false });
      }
      if (path === "/api/posts/access") return answer({});
      return answer({
        docs: [{ id: "p1", title: "Live one" }],
        totalDocs: 2,
        hasNextPage: false,
      });
    }),
  );
});
// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
});

const tabs = async () => {
  const nav = await screen.findByRole("navigation", {
    name: "Filter by status",
  });
  const links = within(nav).getAllByRole("link");
  await vi.waitFor(() =>
    expect(links.some((l) => l.textContent!.includes("…"))).toBe(false),
  );
  return within(nav)
    .getAllByRole("link")
    .map((l) => l.textContent!.replace(/\s+/g, " ").trim());
};

// First in the file: once a Trash tab has loaded its text, it stays for the run.
test("the Trash's text loads only with the Trash tab", async () => {
  render(ListPage);
  await screen.findByRole("link", { name: "Trash (3)" });
  expect(() => t("trash.restore")).toThrow();
  cleanup();
  at("?status=trash");
  render(ListPage);
  await screen.findByRole("button", { name: "Restore Spring sale" });
  expect(t("trash.restore")).toBe("Restore");
});

test("Trash (3) is the last status link for a trasher", async () => {
  render(ListPage);
  expect(await tabs()).toEqual([
    "All (2)",
    "Published (2)",
    "Drafts (2)",
    "Scheduled (2)",
    "Trash (3)",
  ]);
  expect(
    screen.getByRole("link", { name: "Trash (3)" }).getAttribute("href"),
  ).toBe("/admin/collections/posts/?status=trash");
});

test("without drafts the links are All and Trash only when non-empty", async () => {
  session.schemas = [entry(false)];
  as({ delete: true });
  render(ListPage);
  expect(await tabs()).toEqual(["All (2)", "Trash (3)"]);
  cleanup();
  bin = [];
  render(ListPage);
  await screen.findByRole("link", { name: "Live one" });
  await vi.waitFor(() =>
    expect(calls().some((c) => c.includes("/api/posts/trash?"))).toBe(true),
  );
  await new Promise((r) => setTimeout(r));
  expect(
    screen.queryByRole("navigation", { name: "Filter by status" }),
  ).toBeNull();
});

test("an Author without readDrafts on a drafts collection sees no Trash", async () => {
  as({ delete: "conditional" });
  render(ListPage);
  await screen.findByRole("link", { name: "Live one" });
  expect(screen.queryByRole("link", { name: /Trash/ })).toBeNull();
  expect(calls().some((c) => c.includes("/trash"))).toBe(false);
  // The address can't open it either.
  cleanup();
  at("?status=trash");
  render(ListPage);
  await screen.findByRole("link", { name: "Live one" });
  expect(calls().some((c) => c.includes("/trash"))).toBe(false);
});

test("trash rows show Deleted, not Status, newest first", async () => {
  at("?status=trash");
  render(ListPage);
  const table = await screen.findByRole("table");
  expect(
    calls().some(
      (c) =>
        c.startsWith("GET /api/posts/trash?") &&
        c.includes("sort=-deletedAt") &&
        !c.includes("limit=1&"),
    ),
  ).toBe(true);
  expect(
    within(table).getByRole("columnheader", { name: /^Deleted/ }),
  ).toBeTruthy();
  expect(
    within(table).queryByRole("columnheader", { name: /Status/ }),
  ).toBeNull();
  // Sortable by when it went, and by title.
  expect(
    within(table)
      .getByRole("link", { name: /Deleted/ })
      .getAttribute("href"),
  ).toContain("sort=deletedAt");
  expect(
    within(table).getByRole("link", { name: /Title/ }).getAttribute("href"),
  ).toContain("sort=title");
  // Titles open the read-only view, never the edit screen; the full time is on the age.
  expect(within(table).getByRole("link", { name: "Spring sale" }).getAttribute("href")).toBe("/admin/collections/posts/trash/s1/");
  const time = within(table).getAllByText("3h ago")[0];
  expect(time.getAttribute("title")).toMatch(/\d{4}/);
  expect(
    screen
      .getByRole("link", { name: "Trash (3)" })
      .getAttribute("aria-current"),
  ).toBe("page");
});

test("Restore says the title is back with Edit it", async () => {
  at("?status=trash");
  render(ListPage);
  (await screen.findByRole("button", { name: "Restore Spring sale" })).click();
  expect((await screen.findByText("“Spring sale” is back.")).closest("[role=status]")).toBeNull();
  // Read out by the layout's region, which stays mounted.
  await vi.waitFor(() => expect(said.text).toBe("“Spring sale” is back."));
  expect(
    screen.getByRole("link", { name: "Edit it" }).getAttribute("href"),
  ).toBe("/admin/collections/posts/s1/");
  expect(calls()).toContain("POST /api/posts/trash/s1/restore");
  await vi.waitFor(() => expect(screen.queryByText("Spring sale")).toBeNull());
  expect(await screen.findByRole("link", { name: "Trash (2)" })).toBeTruthy();
});

test("Delete permanently confirms one document, then deletes it", async () => {
  at("?status=trash");
  render(ListPage);
  (
    await screen.findByRole("button", { name: "Delete permanently Old news" })
  ).click();
  const dialog = await screen.findByRole("dialog", {
    name: "Permanently delete 1 document? This can't be undone.",
  });
  within(dialog).getByRole("button", { name: "Delete permanently" }).click();
  await vi.waitFor(() =>
    expect(calls()).toContain("DELETE /api/posts/trash/s2"),
  );
  await vi.waitFor(() => expect(screen.queryByText("Old news")).toBeNull());
  expect(screen.queryByRole("dialog")).toBeNull();
  // Read out, as the row and the dialog are gone (D12).
  expect((await screen.findByText("Deleted 1 post.")).closest("[role=status]")).toBeNull();
  await vi.waitFor(() => expect(said.text).toBe("Deleted 1 post."));
});

test("Empty Trash confirms with the count and reports what went", async () => {
  emptied = 2;
  at("?status=trash");
  render(ListPage);
  await screen.findByRole("link", { name: "Trash (3)" });
  screen.getByRole("button", { name: "Empty Trash" }).click();
  const dialog = await screen.findByRole("dialog", {
    name: "Permanently delete all 3 documents in the Trash? This can't be undone.",
  });
  within(dialog).getByRole("button", { name: "Empty Trash" }).click();
  await vi.waitFor(() => expect(calls()).toContain("DELETE /api/posts/trash"));
  expect((await screen.findByText("Deleted 2. 1 changed while emptying and was left.")).closest("[role=status]")).toBeNull();
  await vi.waitFor(() => expect(said.text).toBe("Deleted 2. 1 changed while emptying and was left."));
  expect(await screen.findByText("The Trash is empty.")).toBeTruthy();
});

test("Empty Trash with one document says the 1 document", async () => {
  bin = bin.slice(0, 1);
  emptied = 1;
  at("?status=trash");
  render(ListPage);
  await screen.findByRole("link", { name: "Trash (1)" });
  screen.getByRole("button", { name: "Empty Trash" }).click();
  expect(await screen.findByRole("dialog", { name: "Permanently delete the 1 document in the Trash? This can't be undone." })).toBeTruthy();
});

test("a refused restore opens RestoreProblem with the server's reasons", async () => {
  const real = vi.mocked(fetch).getMockImplementation()!;
  // The server's real shape for a refused restore: no detail, the reasons in errors[].
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    init?.method === "POST"
      ? new Response(JSON.stringify({ title: "Validation failed", status: 422, errors: [{ path: "title", message: "the draft: must be unique" }] }), {
          status: 422,
          headers: { "content-type": "application/problem+json" },
        })
      : real(url, init),
  );
  at("?status=trash");
  render(ListPage);
  const restore = await screen.findByRole("button", { name: "Restore Spring sale" });
  restore.click();
  const dialog = await screen.findByRole("dialog", { name: "Spring sale" });
  expect(within(dialog).getByRole("listitem").textContent?.replace(/\s+/g, " ").trim()).toBe("Title Draft must be unique");
  expect(screen.queryByRole("alert")).toBeNull();
  within(dialog).getByRole("button", { name: "Close" }).click();
  await vi.waitFor(() => expect(document.activeElement).toBe(restore));
});

test("a refused restore without reasons offers no Try again, which would only reload the list", async () => {
  const real = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    init?.method === "POST"
      ? new Response(JSON.stringify({ title: "Forbidden", status: 403, detail: "You can only restore your own posts." }), {
          status: 403,
          headers: { "content-type": "application/problem+json" },
        })
      : real(url, init),
  );
  at("?status=trash");
  render(ListPage);
  (await screen.findByRole("button", { name: "Restore Spring sale" })).click();
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("You can only restore your own posts.");
  expect(within(alert).queryByRole("button", { name: "Try again" })).toBeNull();
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("a list's Undo doesn't linger once the Trash deletes or restores", async () => {
  render(ListPage);
  (await screen.findByRole("button", { name: /^Trash Live one/ })).click();
  await screen.findByRole("button", { name: "Undo" });
  at("?status=trash");
  (await screen.findByRole("button", { name: "Delete permanently Old news" })).click();
  within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete permanently" }).click();
  await screen.findByText("Deleted 1 post.");
  expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  expect(screen.queryByText("Moved “Live one” to the Trash.")).toBeNull();
});

test("on a library the Trash is a table, with no upload or view switch", async () => {
  session.schemas = [{ ...entry(true), schema: { ...entry(true).schema, upload: true } }];
  as({ readDrafts: true, delete: true, create: true });
  at("?status=trash");
  render(ListPage);
  await screen.findByRole("table");
  expect(screen.queryByRole("group", { name: "View" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Upload" })).toBeNull();
  // The table's own page box only: the grid's, in the bulk bar, isn't there too.
  await screen.findByRole("checkbox", { name: "Select Spring sale" });
  expect(screen.getAllByRole("checkbox", { name: "Select all on this page" })).toHaveLength(1);
});

test("an empty Trash says so", async () => {
  bin = [];
  at("?status=trash");
  render(ListPage);
  expect(await screen.findByText("The Trash is empty.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Empty Trash" })).toBeNull();
});

test("a failed trash load shows Retry and the request id", async () => {
  failNext = new Response(
    JSON.stringify({ title: "Boom", status: 500, requestId: "r9" }),
    { status: 500, headers: { "content-type": "application/problem+json" } },
  );
  at("?status=trash");
  render(ListPage);
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("r9");
  within(alert).getByRole("button", { name: "Try again" }).click();
  expect(
    await screen.findByRole("button", { name: "Restore Spring sale" }),
  ).toBeTruthy();
});

test("a bulk restore's See why opens RestoreProblem with the server's words", async () => {
  const real = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    init?.method === "POST" && String(url).includes("/s2/")
      ? new Response(JSON.stringify({ title: "Validation failed", status: 422, errors: [{ path: "title", message: "the published copy: must be unique" }] }), {
          status: 422,
          headers: { "content-type": "application/problem+json" },
        })
      : real(url, init),
  );
  at("?status=trash");
  render(ListPage);
  const bar = await screen.findByRole("region", { name: "Bulk actions" });
  expect(within(bar).queryByRole("button", { name: "Move to Trash" })).toBeNull();
  (await screen.findByRole("checkbox", { name: "Select Spring sale" })).click();
  screen.getByRole("checkbox", { name: "Select Old news" }).click();
  (await within(bar).findByRole("button", { name: "Restore" })).click();
  const why = await within(bar).findByRole("button", { name: "See why Old news" });
  expect(within(bar).getByRole("status").textContent).toBe("1 post is back from the Trash. 1 couldn't be brought back: Old news (the published copy: must be unique).");
  expect(calls()).toEqual(expect.arrayContaining(["POST /api/posts/trash/s1/restore", "POST /api/posts/trash/s2/restore"]));
  why.click();
  const dialog = await screen.findByRole("dialog", { name: "Old news" });
  const row = within(dialog).getByRole("listitem");
  expect(row.textContent?.replace(/\s+/g, " ").trim()).toBe("Title Published must be unique");
  within(dialog).getByRole("button", { name: "Open read only" }).click();
  expect(goto).toHaveBeenCalledWith("/admin/collections/posts/trash/s2/");
});

test("a refusal coded missing-link adds the missing-link line", async () => {
  const real = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    init?.method === "POST" && String(url).includes("/s2/")
      ? new Response(
          JSON.stringify({ title: "Validation failed", status: 422, code: "missing-link", errors: [{ path: "title", message: "links to a document that isn't there" }] }),
          { status: 422, headers: { "content-type": "application/problem+json" } },
        )
      : real(url, init),
  );
  at("?status=trash");
  render(ListPage);
  const bar = await screen.findByRole("region", { name: "Bulk actions" });
  (await screen.findByRole("checkbox", { name: "Select Old news" })).click();
  (await within(bar).findByRole("button", { name: "Restore" })).click();
  (await within(bar).findByRole("button", { name: "See why Old news" })).click();
  const dialog = await screen.findByRole("dialog", { name: "Old news" });
  expect(within(dialog).getByText("A document it links to has been deleted. Restore that first, or remove the link after restoring.")).toBeTruthy();
});
