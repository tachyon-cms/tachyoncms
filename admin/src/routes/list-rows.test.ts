// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { beforeNavigate } from "$app/navigation";
import { page } from "$app/state";
import { session } from "#lib/session.svelte.ts";
import Edit from "#lib/edit/Edit.svelte";
import Library from "#lib/media/Library.svelte";
import ListPage from "./collections/[slug]/+page.svelte";
import Dashboard from "./+page.svelte";

vi.mock("$app/state", () => ({
  page: { state: {}, params: { slug: "posts" }, url: new URL("https://cms.test/admin/collections/posts/") },
}));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
// `Entry` types `fields` through its index signature; the server sends it beside the answers.
const title = { title: { read: true } } as never;
const docs = [
  { id: "mine", title: "Mine", updatedAt: "2026-12-14T10:00:00.000Z" },
  { id: "theirs", title: "Theirs", updatedAt: "2026-12-14T09:00:00.000Z" },
];
type A = boolean | "conditional";
const as = (update: A, del: A = update) => {
  session.access = {
    collections: { posts: { read: true, update, delete: del, fields: title } },
    globals: {},
    schemas: false,
    users: false,
  };
};
let theirs: Record<string, boolean> = {};
const sent = () => vi.mocked(fetch).mock.calls.map((c) => String(c[0]));

beforeEach(() => {
  theirs = { update: false, delete: false };
  session.schemas = [
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", lockDocuments: false, fields: [{ name: "title", type: "text" }] } },
  ] as typeof session.schemas;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) =>
      url.startsWith("/api/posts/access?") ? answer({ mine: { update: true, delete: true }, theirs }) : answer({ docs, totalDocs: 2 }),
    ),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
  page.url = new URL("https://cms.test/admin/collections/posts/");
});

const row = async (name: string) => within((await screen.findByRole("link", { name })).closest("tr")!);
const pageBox = () => screen.getByRole("checkbox", { name: "Select all on this page" }) as HTMLInputElement;

test("a post the caller can read but not change offers View, and no Trash or checkbox", async () => {
  // An Author: update and delete are their own posts only.
  as("conditional");
  render(ListPage);
  const other = await row("Theirs");
  // Each link names its row, as Trash does.
  expect(other.getByRole("link", { name: "View Theirs" }).getAttribute("href")).toBe("/admin/collections/posts/theirs/");
  expect(other.queryByRole("link", { name: /^Edit/ })).toBeNull();
  expect(other.queryByRole("button", { name: /Trash/ })).toBeNull();
  expect(other.queryByRole("checkbox")).toBeNull();
  const mine = await row("Mine");
  expect(await mine.findByRole("link", { name: "Edit Mine" })).toBeTruthy();
  expect(mine.getByRole("button", { name: /Trash/ })).toBeTruthy();
  expect(mine.getByRole("checkbox", { name: /Mine/ })).toBeTruthy();
  // One request for the page's answers, not one per row.
  expect(sent().filter((u) => u.includes("/access"))).toEqual(["/api/posts/access?ids=mine,theirs"]);

  // Select this page picks only what can be changed, and offers no "Select all" that would
  // take in the row it left out.
  pageBox().click();
  await vi.waitFor(() => expect(pageBox().checked).toBe(true));
  expect(screen.getByText("1 selected")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Select all \d/ })).toBeNull();
});

test("a post the caller can't change but may trash keeps its checkbox and Trash", async () => {
  as("conditional");
  theirs = { update: false, delete: true };
  render(ListPage);
  const other = await row("Theirs");
  expect(other.getByRole("link", { name: "View Theirs" })).toBeTruthy();
  expect(await other.findByRole("button", { name: /Trash/ })).toBeTruthy();
  expect(other.getByRole("checkbox")).toBeTruthy();
});

test("a page with nothing the caller may pick disables Select all on this page", async () => {
  as("conditional");
  vi.mocked(fetch).mockImplementation(async (url) =>
    String(url).startsWith("/api/posts/access?") ? answer({ mine: { update: false, delete: false }, theirs }) : answer({ docs, totalDocs: 2 }),
  );
  render(ListPage);
  await row("Mine");
  await vi.waitFor(() => expect(sent().filter((u) => u.includes("/access"))).toHaveLength(1));
  expect(pageBox().disabled).toBe(true);
});

test("rows show before their answers, read-only until the answers say otherwise", async () => {
  as("conditional");
  let release = () => {};
  const held = new Promise<void>((r) => (release = r));
  vi.mocked(fetch).mockImplementation(async (url) => {
    if (!String(url).startsWith("/api/posts/access?")) return answer({ docs, totalDocs: 2 });
    await held;
    return answer({ mine: { update: true, delete: true }, theirs });
  });
  render(ListPage);
  const mine = await row("Mine");
  expect(mine.getByRole("link", { name: "View Mine" })).toBeTruthy();
  expect(mine.queryByRole("button", { name: /Trash/ })).toBeNull();
  expect(mine.queryByRole("checkbox")).toBeNull();
  release();
  expect(await mine.findByRole("link", { name: "Edit Mine" })).toBeTruthy();
  expect(mine.getByRole("checkbox", { name: /Mine/ })).toBeTruthy();
});

test("a failed answer shows its error and leaves the rows read-only", async () => {
  as("conditional");
  vi.mocked(fetch).mockImplementation(async (url) =>
    String(url).startsWith("/api/posts/access?")
      ? new Response(JSON.stringify({ title: "Oops", status: 500 }), { status: 500, headers: { "content-type": "application/problem+json" } })
      : answer({ docs, totalDocs: 2 }),
  );
  render(ListPage);
  expect(await screen.findByRole("alert")).toBeTruthy();
  const mine = await row("Mine");
  expect(mine.getByRole("link", { name: "View Mine" })).toBeTruthy();
  expect(mine.queryByRole("button", { name: /Trash/ })).toBeNull();
  expect(mine.queryByRole("checkbox")).toBeNull();
});

test("a page of only the caller's own offers no Select all that would reach others' posts", async () => {
  as("conditional");
  const own = [
    { id: "mine", title: "Mine", updatedAt: "2026-12-14T10:00:00.000Z" },
    { id: "also", title: "Also mine", updatedAt: "2026-12-14T09:00:00.000Z" },
  ];
  const yes = { update: true, delete: true };
  vi.mocked(fetch).mockImplementation(async (url) =>
    String(url).startsWith("/api/posts/access?") ? answer({ mine: yes, also: yes }) : answer({ docs: own, totalDocs: 3 }),
  );
  render(ListPage);
  await (await row("Mine")).findByRole("checkbox", { name: /Mine/ });
  pageBox().click();
  await vi.waitFor(() => expect(pageBox().checked).toBe(true));
  expect(screen.getByText("2 selected")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Select all \d/ })).toBeNull();
});

test("a role that can't update the collection sees View everywhere, without asking", async () => {
  as(false);
  render(ListPage);
  expect((await row("Theirs")).getByRole("link", { name: "View Theirs" })).toBeTruthy();
  expect((await row("Mine")).getByRole("link", { name: "View Mine" })).toBeTruthy();
  expect(sent().some((u) => u.includes("/access"))).toBe(false);
});

test("an Editor's rows are as before, with no answers asked for", async () => {
  as(true);
  render(ListPage);
  const other = await row("Theirs");
  expect(other.getByRole("link", { name: "Edit Theirs" })).toBeTruthy();
  expect(other.getByRole("checkbox")).toBeTruthy();
  expect(sent().some((u) => u.includes("/access"))).toBe(false);
});

test("Recently edited marks a post the caller can only view", async () => {
  as("conditional");
  render(Dashboard);
  const other = (await screen.findByRole("link", { name: "Theirs" })).closest("li")!;
  expect(other.textContent).toContain("View only");
  expect((await screen.findByRole("link", { name: "Mine" })).closest("li")!.textContent).not.toContain("View only");
});

test("Recently edited whose answers fail says so and marks every post View only", async () => {
  as("conditional");
  vi.mocked(fetch).mockImplementation(async (url) =>
    String(url).startsWith("/api/posts/access?")
      ? new Response(JSON.stringify({ title: "Oops", status: 500 }), { status: 500, headers: { "content-type": "application/problem+json" } })
      : answer({ docs, totalDocs: 2 }),
  );
  render(Dashboard);
  expect(await screen.findByRole("alert")).toBeTruthy();
  for (const name of ["Mine", "Theirs"]) {
    expect((await screen.findByRole("link", { name })).closest("li")!.textContent).toContain("View only");
  }
});

test("the media grid offers no checkbox or Trash on a file the caller can't change", () => {
  as("conditional");
  const files = [
    { id: "mine", filename: "mine.png" },
    { id: "theirs", filename: "theirs.png" },
  ];
  const own = new Map([
    ["mine", { update: true, delete: true }],
    ["theirs", { update: false, delete: false }],
  ]);
  const schema = { slug: "posts", fields: [], upload: true };
  render(Library, { schema, label: "Media", docs: files, folders: [], folderHref: () => "", own, picked: () => false, pickable: (id: string) => id === "mine" });
  const tile = (name: string) => within(screen.getByRole("link", { name: new RegExp(name) }).closest("li")!);
  expect(tile("theirs.png").queryByRole("checkbox")).toBeNull();
  expect(tile("theirs.png").queryByRole("button", { name: /Trash/ })).toBeNull();
  expect(tile("theirs.png").getByText("View only")).toBeTruthy();
  expect(tile("mine.png").getByRole("checkbox")).toBeTruthy();
  expect(tile("mine.png").getByRole("button", { name: /Trash/ })).toBeTruthy();
});

// The users collection as an Author's session has it: readable, as everyone's own account is.
const usersEntry = { id: "users", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", fields: [{ name: "name", type: "text" }] } };
const usersRead = { read: true, create: true, update: "conditional", delete: false, fields: { name: { read: true } } } as never;
const onUsers = (users: boolean) => {
  session.schemas = [...session.schemas, usersEntry] as typeof session.schemas;
  session.access = { collections: { posts: { read: true, update: true, delete: true, fields: title }, users: usersRead }, globals: {}, schemas: false, users };
  page.params.slug = "users";
};
afterEach(() => {
  page.params.slug = "posts";
  page.url = new URL("https://cms.test/admin/collections/posts/");
});

test.each([
  ["list", () => render(ListPage)],
  ["edit screen", () => render(Edit, { mode: "edit", slug: "users", id: "u2" })],
])("without the ability the users %s says so and fetches nothing", async (_, open) => {
  onUsers(false);
  open();
  expect(await screen.findByText("You don't have permission to manage users.")).toBeTruthy();
  expect(screen.getByRole("heading", { level: 1, name: "Users" })).toBeTruthy();
  expect(screen.getByRole("link", { name: "Dashboard" }).getAttribute("href")).toBe("/admin/");
  const own = screen.getByRole("link", { name: "Your account" });
  expect(own.getAttribute("href")).toBe("/admin/account/");
  expect(own.closest("p")!.textContent).toBe("Change your own account on Your account.");
  expect(sent().filter((u) => u.includes("/api/users"))).toEqual([]);
});

test("a user manager's users list offers Add new user (C10)", async () => {
  onUsers(true);
  vi.mocked(fetch).mockImplementation(async () => answer({ docs: [{ id: "u1", name: "Aubrey" }], totalDocs: 1 }));
  render(ListPage);
  expect(await screen.findByRole("link", { name: "Aubrey" })).toBeTruthy();
  expect(screen.queryByText(/permission/)).toBeNull();
  expect(within(screen.getByRole("main")).getByRole("link", { name: "Add new user" }).getAttribute("href")).toBe("/admin/collections/users/new/");
});

test("the dashboard gives the users collection no panel of its own", async () => {
  onUsers(true);
  render(Dashboard);
  await screen.findByRole("link", { name: "Mine" });
  expect(sent().filter((u) => u.includes("/api/users"))).toEqual([]);
  expect(screen.queryByRole("heading", { name: "Users" })).toBeNull();
});

test("adding a user has its own screen (C10), which reads no user", async () => {
  onUsers(true);
  render(Edit, { mode: "create", slug: "users" });
  expect(await screen.findByRole("heading", { level: 1, name: "Add new user" })).toBeTruthy();
  expect(sent().filter((u) => u.includes("/api/users"))).toEqual([]);
});

// U2-U4: the users list as a manager sees it. Ada is the Admin, Ann an Author, Pat manages people.
const people = [
  { id: "u1", name: "Ada", email: "ada@example.com", role: "admin", updatedAt: "2026-12-14T10:00:00.000Z" },
  { id: "u2", name: "Ann", email: "ann@example.com", role: "author", updatedAt: "2026-12-14T09:00:00.000Z" },
  { id: "u3", name: "Pat", email: "pat@example.com", role: "people", updatedAt: "2026-12-14T08:00:00.000Z" },
];
const managing = { content: "own", schemas: false, users: true } as const;
const roleList = (admins: number) => [
  { slug: "admin", name: "Admin", builtin: true, abilities: { content: "all", schemas: true, users: true }, holders: admins },
  { slug: "author", name: "Author", builtin: true, abilities: { content: "own", schemas: false, users: false }, holders: 1 },
  { slug: "people", name: "People manager", builtin: false, abilities: managing, holders: 1 },
];
const usersAs = (me: { id: string; role: string; abilities: object }, admins = 2) => {
  onUsers(true);
  session.access!.collections.users = { read: true, create: true, update: true, delete: true, fields: { name: { read: true } } } as never;
  session.me = { email: "", ...me } as typeof session.me;
  vi.mocked(fetch).mockImplementation(async (url) => {
    const u = String(url);
    if (u === "/api/admin/roles") return answer({ docs: roleList(admins) });
    return answer(u.includes("zed") ? { docs: [], totalDocs: 0 } : { docs: people, totalDocs: 3 });
  });
};
const asAdmin = (admins = 2) => usersAs({ id: "u1", role: "admin", abilities: { content: "all", schemas: true, users: true } }, admins);
afterEach(() => {
  session.me = null;
});

test("users rows show email and role names after the title", async () => {
  asAdmin();
  render(ListPage);
  const ann = await row("Ann");
  expect(screen.getAllByRole("columnheader").map((h) => h.textContent!.trim())).toEqual(["Select all on this page", "Name", "Email", "Role", expect.stringMatching(/^Updated/)]);
  expect(ann.getByText("ann@example.com")).toBeTruthy();
  expect(ann.getByText("Author")).toBeTruthy();
  expect((await row("Pat")).getByText("People manager")).toBeTruthy();
  expect((screen.getByRole("searchbox") as HTMLInputElement).placeholder).toBe("Search users by name");
  expect(sent().filter((u) => u === "/api/admin/roles")).toHaveLength(1);
  // D2: beside Add new user.
  expect(screen.getByRole("link", { name: "Manage roles" }).getAttribute("href")).toBe("/admin/settings/roles/");
});

test("email and role are neither sortable nor filters", async () => {
  asAdmin();
  render(ListPage);
  await row("Ann");
  const head = (name: string) => within(screen.getAllByRole("columnheader").find((h) => h.textContent!.trim() === name)!);
  expect(head("Name").queryByRole("link")).toBeTruthy();
  expect(head("Email").queryByRole("link")).toBeNull();
  expect(head("Role").queryByRole("link")).toBeNull();
  screen.getByRole("button", { name: "Filter" }).click();
  const field = (await screen.findAllByRole("combobox"))[0]!;
  const offered = within(field).getAllByRole("option").map((o) => o.textContent);
  expect(offered).not.toContain("Email");
  expect(offered).not.toContain("Role");
});

test("your own row has no checkbox and edits on Your account", async () => {
  asAdmin();
  render(ListPage);
  const own = await row("Ada (you)");
  expect(own.getByRole("link", { name: "Ada (you)" }).getAttribute("href")).toBe("/admin/account/");
  expect(own.getByRole("link", { name: "Edit Ada" }).getAttribute("href")).toBe("/admin/account/");
  expect(own.queryByRole("checkbox")).toBeNull();
  expect(own.queryByRole("button", { name: /Trash|Delete/ })).toBeNull();
  const ann = await row("Ann");
  expect(ann.getByRole("checkbox", { name: /Ann/ })).toBeTruthy();
  expect(ann.getByRole("button", { name: /Trash|Delete/ })).toBeTruthy();
});

test("a manager sees Admin rows as View with no Delete", async () => {
  usersAs({ id: "u3", role: "people", abilities: managing });
  render(ListPage);
  const ada = await row("Ada");
  expect(ada.getByRole("link", { name: "View Ada" }).getAttribute("href")).toBe("/admin/collections/users/u1/");
  expect(ada.queryByRole("link", { name: /^Edit/ })).toBeNull();
  expect(ada.queryByRole("button", { name: /Trash|Delete/ })).toBeNull();
  expect(ada.queryByRole("checkbox")).toBeNull();
  // An Author is in a people manager's reach.
  const ann = await row("Ann");
  expect(ann.getByRole("link", { name: "Edit Ann" })).toBeTruthy();
  expect(ann.getByRole("checkbox", { name: /Ann/ })).toBeTruthy();
});

test("the only Admin's row can't be picked or deleted", async () => {
  // Another Admin, signed in, whose count is out of date: the rule follows the count.
  usersAs({ id: "u9", role: "admin", abilities: { content: "all", schemas: true, users: true } }, 1);
  render(ListPage);
  const ada = await row("Ada");
  expect(ada.getByRole("link", { name: "Edit Ada" })).toBeTruthy();
  expect(ada.queryByRole("button", { name: /Trash|Delete/ })).toBeNull();
  expect(ada.queryByRole("checkbox")).toBeNull();
  expect((await row("Ann")).getByRole("checkbox", { name: /Ann/ })).toBeTruthy();
});

test("a search that finds no users says so and offers to clear it", async () => {
  asAdmin();
  page.url = new URL("https://cms.test/admin/collections/users/?search=zed");
  render(ListPage);
  const empty = (await screen.findByText("No users match.")).closest("div")!;
  expect(within(empty).getByRole("link", { name: "Clear search and filters" })).toBeTruthy();
});

test("a users page offers no Select all that would reach rows it can't pick", async () => {
  // Another Admin, so every row on this page can be picked; rows on other pages may not be.
  usersAs({ id: "u9", role: "admin", abilities: { content: "all", schemas: true, users: true } });
  const fetched = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    String(url).startsWith("/api/users?") ? answer({ docs: people, totalDocs: 30, hasNextPage: true }) : fetched(url, init),
  );
  render(ListPage);
  await (await row("Ann")).findByRole("checkbox", { name: /Ann/ });
  pageBox().click();
  await vi.waitFor(() => expect(pageBox().checked).toBe(true));
  expect(screen.getByText("3 selected")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Select all \d/ })).toBeNull();
});

test("the users search hint waits for its text, whatever loaded it before", async () => {
  // Fresh modules: users.json not yet loaded, as on a direct visit.
  vi.resetModules();
  // The library too, so it mounts with the same fresh Svelte the page compiles against.
  const [lib, { session: fresh }, { page: freshPage }, { default: Fresh }] = await Promise.all([
    import("@testing-library/svelte"),
    import("#lib/session.svelte.ts"),
    import("$app/state"),
    import("./collections/[slug]/+page.svelte"),
  ]);
  fresh.schemas = [usersEntry] as typeof fresh.schemas;
  fresh.access = { collections: { users: { read: true, create: true, update: true, delete: true, fields: { name: { read: true } } } }, globals: {}, schemas: false, users: true } as never;
  fresh.me = { id: "u1", email: "", role: "admin", abilities: { content: "all", schemas: true, users: true } } as typeof fresh.me;
  freshPage.params.slug = "users";
  let release = () => {};
  const held = new Promise<void>((r) => (release = r));
  vi.mocked(fetch).mockImplementation(async (url) => {
    if (String(url) !== "/api/admin/roles") return answer({ docs: people, totalDocs: 3 });
    await held;
    return answer({ docs: roleList(2) });
  });
  try {
    lib.render(Fresh);
    const box = (await lib.screen.findByRole("searchbox")) as HTMLInputElement;
    expect(box.placeholder).toBe("");
    release();
    await vi.waitFor(() => expect(box.placeholder).toBe("Search users by name"));
  } finally {
    lib.cleanup();
    freshPage.params.slug = "posts";
  }
});

// D8: deleting users from the list.
const deletes = () => vi.mocked(fetch).mock.calls.filter(([, init]) => init?.method === "DELETE").map(([url]) => String(url));
/** As `asAdmin`, with each DELETE answered by `reply` for the user's ID. */
const deletingAs = (reply: (id: string) => Response) => {
  asAdmin();
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  const fetched = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) => (init?.method === "DELETE" ? reply(String(url).split("/").pop()!) : fetched(url, init)));
};
const problem = (status: number, detail: string, more: Record<string, string> = {}) =>
  new Response(JSON.stringify({ title: "No", status, detail, ...more }), { status, headers: { "content-type": "application/problem+json" } });

test("the single delete names what it ends", async () => {
  deletingAs(() => new Response(null, { status: 204 }));
  render(ListPage);
  const ann = await row("Ann");
  (await ann.findByRole("button", { name: "Delete Ann" })).click();
  expect(ann.queryByRole("button", { name: /Trash/ })).toBeNull();
  let dialog = within(await screen.findByRole("dialog", { name: "Delete Ann?" }));
  expect(dialog.getByText(/This can't be undone/)).toBeTruthy();
  expect(dialog.getByText(/ann@example.com is free again/)).toBeTruthy();
  dialog.getByRole("button", { name: "Cancel" }).click();
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(deletes()).toEqual([]);

  ann.getByRole("button", { name: "Delete Ann" }).click();
  dialog = within(await screen.findByRole("dialog", { name: "Delete Ann?" }));
  dialog.getByRole("button", { name: "Delete Ann" }).click();
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(deletes()).toEqual(["/api/users/u2"]);
  // Gone for good: said once, and no Undo.
  expect(await screen.findByText("Deleted Ann.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
});

test("a linked refusal shows the server's sentence inside the spec's", async () => {
  let answer = problem(409, "2 other documents link to this one; remove those links first", { code: "linked", requestId: "req-7" });
  deletingAs(() => answer);
  render(ListPage);
  (await (await row("Ann")).findByRole("button", { name: "Delete Ann" })).click();
  const dialog = within(await screen.findByRole("dialog", { name: "Delete Ann?" }));
  dialog.getByRole("button", { name: "Delete Ann" }).click();
  const alert = within(await dialog.findByRole("alert"));
  expect(alert.getByText("Ann can't be deleted yet: 2 other documents link to this one; remove those links first.")).toBeTruthy();
  expect(alert.getByText("Request ID: req-7")).toBeTruthy();
  // It's the code that says so, not the words: a 409 without it is shown as sent.
  answer = problem(409, "Other documents link to this one; remove those links first");
  dialog.getByRole("button", { name: "Delete Ann" }).click();
  await vi.waitFor(() => expect(dialog.getByRole("alert").textContent!.trim()).toBe("Other documents link to this one; remove those links first"));
  // Any other refusal is the server's own sentence; the dialog stays for another go or Cancel.
  answer = problem(403, "Only an Admin can change or delete an account able to do more than yours.");
  dialog.getByRole("button", { name: "Delete Ann" }).click();
  await vi.waitFor(() => expect(dialog.getByRole("alert").textContent!.trim()).toBe("Only an Admin can change or delete an account able to do more than yours."));
  expect(screen.queryByText("Deleted Ann.")).toBeNull();
});

test("bulk delete asks first, then names each one it couldn't delete", async () => {
  deletingAs((id) => (id === "u3" ? problem(409, "This is the last Admin. Make someone else an Admin first.") : new Response(null, { status: 204 })));
  render(ListPage);
  (await (await row("Ann")).findByRole("checkbox", { name: /Ann/ })).click();
  (await row("Pat")).getByRole("checkbox", { name: /Pat/ }).click();
  const bar = within(screen.getByRole("region", { name: "Bulk actions" }));
  expect(bar.queryByRole("button", { name: "Move to Trash" })).toBeNull();
  await vi.waitFor(() => expect(bar.getByText("2 selected")).toBeTruthy());
  bar.getByRole("button", { name: "Delete permanently" }).click();
  const dialog = within(await screen.findByRole("dialog", { name: "Delete 2 users?" }));
  expect(dialog.getByText(/can't be restored/)).toBeTruthy();
  expect(deletes()).toEqual([]);
  dialog.getByRole("button", { name: "Delete permanently" }).click();
  await vi.waitFor(() =>
    expect(bar.getByRole("status").textContent).toBe("Deleted 1 user. 1 couldn't be deleted: Pat (this is the last Admin. Make someone else an Admin first)."),
  );
  expect(deletes().sort()).toEqual(["/api/users/u2", "/api/users/u3"]);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
});

test("Cancel gives focus back to the Delete clicked, though Safari left it on the body", async () => {
  deletingAs(() => new Response(null, { status: 204 }));
  render(ListPage);
  const opener = await (await row("Ann")).findByRole("button", { name: "Delete Ann" });
  expect(document.activeElement).toBe(document.body);
  opener.click();
  within(await screen.findByRole("dialog", { name: "Delete Ann?" })).getByRole("button", { name: "Cancel" }).click();
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(document.activeElement).toBe(opener);

  // The bulk button too.
  (await row("Ann")).getByRole("checkbox", { name: /Ann/ }).click();
  const bar = within(screen.getByRole("region", { name: "Bulk actions" }));
  await vi.waitFor(() => expect(bar.getByText("1 selected")).toBeTruthy());
  (document.activeElement as HTMLElement).blur();
  const bulk = bar.getByRole("button", { name: "Delete permanently" });
  bulk.click();
  within(await screen.findByRole("dialog", { name: "Delete Ann?" })).getByRole("button", { name: "Cancel" }).click();
  await vi.waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(document.activeElement).toBe(bulk);
});

test("no leaving while a bulk delete runs, so the ones deleted are always reported", async () => {
  let release!: () => void;
  const held = new Promise<void>((r) => (release = r));
  deletingAs(() => new Response(null, { status: 204 }));
  const fetched = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) => (init?.method === "DELETE" ? held.then(() => fetched(url, init)) : fetched(url, init)));
  render(ListPage);
  (await (await row("Ann")).findByRole("checkbox", { name: /Ann/ })).click();
  (await row("Pat")).getByRole("checkbox", { name: /Pat/ }).click();
  const bar = within(screen.getByRole("region", { name: "Bulk actions" }));
  await vi.waitFor(() => expect(bar.getByText("2 selected")).toBeTruthy());
  bar.getByRole("button", { name: "Delete permanently" }).click();
  const dialog = within(await screen.findByRole("dialog", { name: "Delete 2 users?" }));
  const guard = vi.mocked(beforeNavigate).mock.lastCall![0];
  const nav = () => ({ type: "popstate", cancel: vi.fn() }) as unknown as Parameters<typeof guard>[0];
  // Still asking: a navigation may go, and the page cancels the ask.
  const asking = nav();
  guard(asking);
  expect(asking.cancel).not.toHaveBeenCalled();
  dialog.getByRole("button", { name: "Delete permanently" }).click();
  await vi.waitFor(() => expect(deletes()).toHaveLength(2));
  const running = nav();
  guard(running);
  expect(running.cancel).toHaveBeenCalled();
  release();
  await vi.waitFor(() => expect(bar.getByRole("status").textContent).toBe("Deleted 2 users."));
});

// D10: who else is editing a row, from `GET /api/{slug}/locks` read with each page.
const until = "2026-12-25T10:05:00.000Z";
const withLocks = (locks: unknown) => {
  session.schemas = [
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", fields: [{ name: "title", type: "text" }] } },
  ] as typeof session.schemas;
  session.me = { id: "u1", email: "", role: "editor" } as typeof session.me;
  vi.mocked(fetch).mockImplementation(async (url) => {
    const u = String(url);
    if (u === "/api/posts/locks") return locks instanceof Response ? locks : answer({ locks });
    return answer({ docs, totalDocs: 2 });
  });
};

test("rows someone else holds show the marker and its words", async () => {
  as(true);
  withLocks({ theirs: { lockedBy: { id: "u2", name: "Ana" }, until }, mine: { lockedBy: { id: "u3", name: null }, until } });
  render(ListPage);
  const link = await screen.findByRole("link", { name: "Theirs, Ana is editing" });
  expect(link.querySelector("svg.icon")).toBeTruthy();
  // No space before the title, so the link's text reads from it (a row's checkbox is named by it).
  expect(link.textContent).toMatch(/^Theirs,/);
  // A name withheld from the caller reads as the edit screen's does.
  expect(await screen.findByRole("link", { name: "Mine, Someone is editing" })).toBeTruthy();
  expect(sent().filter((u) => u.includes("/locks"))).toEqual(["/api/posts/locks"]);
});

test("your own locks show nothing", async () => {
  as(true);
  withLocks({ mine: { lockedBy: { id: "u1", name: "Me" }, until }, theirs: { lockedBy: { id: "u2", name: "Ana" }, until } });
  render(ListPage);
  // Once another row's marker shows, the locks are in.
  await screen.findByRole("link", { name: "Theirs, Ana is editing" });
  const mine = await screen.findByRole("link", { name: "Mine" });
  expect(mine.querySelector("svg.icon")).toBeNull();
  expect(mine.textContent).not.toMatch(/is editing/);
  expect(mine.textContent).toBe("Mine");
});

test("a row's Trash asks not to land on a post someone is editing, and says who is", async () => {
  as(true);
  withLocks({});
  const base = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    init?.method === "DELETE"
      ? new Response(JSON.stringify({ title: "Locked", status: 423, code: "locked", detail: "Ana is editing this document.", lockedBy: { id: "u2", name: "Ana" } }), {
          status: 423,
          headers: { "content-type": "application/problem+json" },
        })
      : base(url, init),
  );
  render(ListPage);
  (await row("Theirs")).getByRole("button", { name: /Trash/ }).click();
  expect(await screen.findByText("Ana is editing it.")).toBeTruthy();
  const del = vi.mocked(fetch).mock.calls.find(([, init]) => init?.method === "DELETE")!;
  expect(String(del[0])).toBe("/api/posts/theirs");
  expect(new Headers(del[1]?.headers).get("tachyon-if-not-locked")).toBe("true");
});

test("a media tile's Trash asks the same, and says who is editing it", async () => {
  as(true);
  withLocks({});
  session.schemas[0]!.schema.upload = {};
  const files = [{ id: "theirs", filename: "theirs.png", updatedAt: "2026-12-14T09:00:00.000Z" }];
  vi.mocked(fetch).mockImplementation(async (url, init) =>
    init?.method === "DELETE"
      ? new Response(JSON.stringify({ title: "Locked", status: 423, code: "locked", detail: "Ana is editing this document.", lockedBy: { id: "u2", name: "Ana" } }), {
          status: 423,
          headers: { "content-type": "application/problem+json" },
        })
      : String(url) === "/api/posts/locks"
        ? answer({ locks: {} })
        : answer({ docs: files, totalDocs: 1 }),
  );
  render(ListPage);
  const tile = within((await screen.findByRole("link", { name: /theirs\.png/ })).closest("li")!);
  tile.getByRole("button", { name: /Trash/ }).click();
  expect(await screen.findByText("Ana is editing it.")).toBeTruthy();
  const del = vi.mocked(fetch).mock.calls.find(([, init]) => init?.method === "DELETE")!;
  expect(String(del[0])).toBe("/api/posts/theirs");
  expect(new Headers(del[1]?.headers).get("tachyon-if-not-locked")).toBe("true");
});

test("a user's own Delete sends no lock header: users have no locks [B3]", async () => {
  deletingAs(() => new Response(null, { status: 204 }));
  render(ListPage);
  (await (await row("Ann")).findByRole("button", { name: "Delete Ann" })).click();
  within(await screen.findByRole("dialog", { name: "Delete Ann?" })).getByRole("button", { name: "Delete Ann" }).click();
  await vi.waitFor(() => expect(deletes()).toEqual(["/api/users/u2"]));
  const del = vi.mocked(fetch).mock.calls.find(([, init]) => init?.method === "DELETE")!;
  expect(new Headers(del[1]?.headers).has("tachyon-if-not-locked")).toBe(false);
});

test("no /locks request without update, on users or with locking off", async () => {
  as(false);
  withLocks({});
  const { unmount } = render(ListPage);
  await row("Theirs");
  unmount();

  as(true);
  withLocks({});
  session.schemas[0]!.schema.lockDocuments = false;
  const off = render(ListPage);
  await row("Theirs");
  off.unmount();

  // A trashed document has no lock.
  as(true);
  withLocks({});
  page.url = new URL("https://cms.test/admin/collections/posts/?status=trash");
  vi.mocked(fetch).mockImplementation(async (url) => (String(url).startsWith("/api/posts/trash?") ? answer({ docs: [], totalDocs: 0 }) : answer({ docs, totalDocs: 2 })));
  const trash = render(ListPage);
  await vi.waitFor(() => expect(sent().some((u) => u.startsWith("/api/posts/trash"))).toBe(true));
  await tick();
  trash.unmount();
  page.url = new URL("https://cms.test/admin/collections/posts/");

  asAdmin();
  render(ListPage);
  await row("Ann");
  expect(sent().filter((u) => u.includes("/locks"))).toEqual([]);
});

test("a failed /locks request leaves the list as it was", async () => {
  as(true);
  withLocks(new Response("{}", { status: 500, headers: { "content-type": "application/json" } }));
  render(ListPage);
  await vi.waitFor(() => expect(sent()).toContain("/api/posts/locks"));
  await tick();
  expect(await screen.findByRole("link", { name: "Theirs" })).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.queryByText(/is editing|went wrong/i)).toBeNull();
});

test("a file someone else holds shows the marker on its tile, from the same read", async () => {
  as(true);
  withLocks({ theirs: { lockedBy: { id: "u2", name: "Ana" }, until }, mine: { lockedBy: { id: "u1", name: "Me" }, until } });
  session.schemas[0]!.schema.upload = true;
  render(ListPage);
  const link = await screen.findByRole("link", { name: /theirs, Ana is editing/ });
  expect(link.closest("ul")!.classList.contains("grid")).toBe(true);
  expect(link.querySelector("svg.icon")).toBeTruthy();
  const mine = screen.getByRole("link", { name: /mine/ });
  expect(mine.textContent).not.toMatch(/is editing/);
  expect(mine.querySelector("svg.icon")).toBeNull();
  expect(sent().filter((u) => u.includes("/locks"))).toEqual(["/api/posts/locks"]);
});

test("a re-read whose /locks fails takes the old markers down", async () => {
  as(true);
  withLocks({});
  let reads = 0;
  vi.mocked(fetch).mockImplementation(async (url, init) => {
    const u = String(url);
    if (init?.method === "DELETE") return answer({});
    if (u === "/api/posts/locks")
      return reads++ ? new Response("{}", { status: 500, headers: { "content-type": "application/json" } }) : answer({ locks: { theirs: { lockedBy: { id: "u2", name: "Ana" }, until } } });
    return answer({ docs, totalDocs: 2 });
  });
  render(ListPage);
  await screen.findByRole("link", { name: "Theirs, Ana is editing" });
  // Trashing a row reads the list again.
  (await row("Mine")).getByRole("button", { name: /Trash/ }).click();
  expect(await screen.findByRole("link", { name: "Theirs" })).toBeTruthy();
  expect(reads).toBe(2);
  expect(screen.queryByText(/is editing/)).toBeNull();
});

// D11: when each scheduled post goes live, and comes down.
const soon = [
  { id: "mine", title: "Mine", updatedAt: "2026-12-14T10:00:00.000Z", _scheduled: { publishAt: "2030-01-01T15:00:00Z" } },
  { id: "theirs", title: "Theirs", updatedAt: "2026-12-14T09:00:00.000Z", _scheduled: { publishAt: "2030-01-02T15:00:00Z", unpublishAt: "2030-02-01T15:00:00Z" } },
];
const withDrafts = (rows: unknown[], url = "?status=scheduled") => {
  session.access = { collections: { posts: { read: true, readDrafts: true, fields: title } }, globals: {}, schemas: false, users: false };
  session.schemas[0]!.schema.versions = { drafts: true };
  page.url = new URL(`https://cms.test/admin/collections/posts/${url}`);
  vi.mocked(fetch).mockImplementation(async () => answer({ docs: rows, totalDocs: rows.length }));
};
// The sort arrow is hidden from screen readers, so it's left out of the names.
const heads = () => screen.getAllByRole("columnheader").map((h) => h.textContent!.replace(/[▲▼]/, "").trim());
const head = (name: string) => screen.getAllByRole("columnheader").find((h) => h.textContent!.replace(/[▲▼]/, "").trim() === name)!;
// The rows' reads, not the tabs' counts.
const sorts = () => sent().filter((u) => u.startsWith("/api/posts?") && u.includes("depth=")).map((u) => new URLSearchParams(u.split("?")[1]).get("sort"));

test("the Scheduled tab adds Publishes, and Unpublishes when any row has one", async () => {
  withDrafts(soon);
  const { unmount } = render(ListPage);
  await row("Mine");
  expect(heads()).toEqual(["Title", "Publishes", "Unpublishes", "Status", "Updated"]);
  expect((await row("Theirs")).getAllByRole("cell")[2]!.querySelector("time")!.getAttribute("datetime")).toBe("2030-02-01T15:00:00Z");
  unmount();

  withDrafts(soon.slice(0, 1));
  render(ListPage);
  await row("Mine");
  expect(heads()).toEqual(["Title", "Publishes", "Status", "Updated"]);
});

test("times show in the browser's zone with ago in the title", async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2030-01-01T12:00:00Z"));
  const resolved = Intl.DateTimeFormat.prototype.resolvedOptions;
  vi.spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions").mockImplementation(function (this: Intl.DateTimeFormat) {
    return { ...resolved.call(this), timeZone: "America/Denver" };
  });
  try {
    withDrafts(soon);
    render(ListPage);
    const time = (await row("Mine")).getByText("Jan 1, 2030, 8:00 AM MST");
    expect(time.tagName).toBe("TIME");
    expect(time.getAttribute("datetime")).toBe("2030-01-01T15:00:00Z");
    expect(time.getAttribute("title")).toBe("in 3h");
  } finally {
    vi.useRealTimers();
    vi.restoreAllMocks();
  }
});

test("the Scheduled tab sorts soonest first and the header flips it", async () => {
  withDrafts(soon);
  render(ListPage);
  await row("Mine");
  expect(sorts()).toEqual(["_publishAt"]);
  expect(head("Publishes").getAttribute("aria-sort")).toBe("ascending");
  expect(within(head("Publishes")).getByRole("link").getAttribute("href")).toContain("sort=-_publishAt");
  // Unpublishes has no sort of its own on the server.
  expect(within(head("Unpublishes")).queryByRole("link")).toBeNull();
});

test("other tabs have no Publishes column and keep their sort", async () => {
  withDrafts(soon, "?status=draft");
  render(ListPage);
  await row("Mine");
  expect(heads()).toEqual(["Title", "Status", "Updated"]);
  expect(head("Updated").getAttribute("aria-sort")).toBe("descending");
  expect(sorts()).toEqual(["-updatedAt"]);
});
