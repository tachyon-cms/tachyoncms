// @vitest-environment jsdom
// Roles (D10): the built-in and custom roles, in words, with how many people hold each.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import type { Role } from "#lib/users/roles.ts";
import Roles from "./+page.svelte";

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const builtIn: Role[] = [
  { slug: "admin", name: "Admin", builtin: true, abilities: { content: "all", schemas: true, users: true }, holders: 1 },
  { slug: "editor", name: "Editor", builtin: true, abilities: { content: "all", schemas: false, users: false }, holders: 2 },
  { slug: "author", name: "Author", builtin: true, abilities: { content: "own", schemas: false, users: false }, holders: 4 },
  { slug: "viewer", name: "Viewer", builtin: true, abilities: { content: "read", schemas: false, users: false }, holders: 0 },
];
const reviewer: Role = { slug: "reviewer", name: "Reviewer", builtin: false, abilities: { content: "own", schemas: false, users: true }, holders: 1 };
const serve = (docs: Role[]) => vi.stubGlobal("fetch", vi.fn(async () => answer({ docs })));
const rowsOf = (table: HTMLElement) =>
  within(table)
    .getAllByRole("row")
    .slice(1)
    .map((r) => [...r.children].map((c) => c.textContent!.trim()));

beforeEach(() => {
  session.access = { collections: {}, globals: {}, schemas: false, users: true };
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
  session.me = null;
});

test("built-in roles show the admin's words and counts, no actions", async () => {
  serve([...builtIn, reviewer]);
  render(Roles);
  expect(screen.getByRole("heading", { level: 1, name: "Roles" })).toBeTruthy();
  const table = await screen.findByRole("table", { name: "Built in" });
  // The caption names the table and its scrolling region, once each.
  const region = screen.getByRole("region", { name: "Built in" });
  expect(region.hasAttribute("aria-label")).toBe(false);
  expect(region.contains(table)).toBe(true);
  expect(rowsOf(table)).toEqual([
    ["Admin", "Everything: all content, content types, people", "1 person"],
    ["Editor", "Writes and publishes any content", "2 people"],
    ["Author", "Writes their own content; can't publish", "4 people"],
    ["Viewer", "Reads content; can't change anything", "0 people"],
  ]);
  // Each count opens the Users list, unfiltered: it can't filter by role yet.
  expect(within(table).getByRole("link", { name: "2 people" }).getAttribute("href")).toBe("/admin/collections/users/");
  expect(within(table).getAllByRole("link")).toHaveLength(4);
  expect(within(table).queryByRole("button")).toBeNull();
  // A custom role's words come from its abilities.
  expect(rowsOf(screen.getByRole("table", { name: "Custom" }))).toEqual([["Reviewer", "Writes their own content; can't publish. Manages people.", "1 person", ""]]);
  expect(vi.mocked(fetch).mock.calls.map((c) => String(c[0]))).toEqual(["/api/admin/roles"]);
});

test("no custom roles says when to add one", async () => {
  serve(builtIn);
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  expect(screen.queryByRole("table", { name: "Custom" })).toBeNull();
  const empty = screen.getByText(/^No custom roles yet\./);
  expect(empty.textContent).toBe("No custom roles yet. Add role when the four built-in ones don't fit.");
  expect(within(empty).getByRole("button", { name: "Add role" })).toBeTruthy();
});

test("a re-read that takes focus with it puts it on the heading", async () => {
  serve(builtIn);
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  screen.getAllByRole("button", { name: "Add role" })[0]!.focus();
  // An access change swaps the page out and back (D19), so the focused button goes.
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
  await screen.findByText("You don't have permission to manage users.");
  session.access = { collections: {}, globals: {}, schemas: false, users: true };
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Roles" })));
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("Add role opens the dialog, and a saved role shows in Custom", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  session.me = { id: "u1", email: "a@example.com", role: "admin", abilities: { content: "all", schemas: true, users: true } };
  let docs = builtIn;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (_url: string, init?: RequestInit) => {
      if (init?.method !== "POST") return answer({ docs });
      const made = { ...(JSON.parse(String(init.body)) as Role), builtin: false, holders: 0 };
      docs = [...builtIn, made];
      return answer(made);
    }),
  );
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  const [, inline] = screen.getAllByRole("button", { name: "Add role" });
  await fireEvent.click(inline!);
  const dialog = screen.getByRole("dialog", { name: "Add role" });
  await fireEvent.input(within(dialog).getByRole("textbox", { name: "Name" }), { target: { value: "Reviewer" } });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Add role" }));
  const custom = await screen.findByRole("table", { name: "Custom" });
  expect(rowsOf(custom)).toEqual([["Reviewer", "Reads content; can't change anything", "0 people", "Edit Reviewer Delete Reviewer"]]);
  expect(screen.queryByRole("dialog")).toBeNull();
  await vi.waitFor(() => expect(screen.getAllByRole("status").filter((s) => s.textContent === "Added the role Reviewer.")).toHaveLength(1));
  // The button that opened it went with the empty state: focus lands on the heading.
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Roles" })));
});

test("without your abilities known, Add role still opens and gives only what anyone may", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  session.me = { id: "u1", email: "a@example.com", role: "reviewer" };
  serve(builtIn);
  render(Roles);
  await screen.findByRole("table", { name: "Built in" });
  await fireEvent.click(screen.getAllByRole("button", { name: "Add role" })[0]!);
  const dialog = screen.getByRole("dialog", { name: "Add role" });
  expect((within(dialog).getByRole("radio", { name: /Write their own/ }) as HTMLInputElement).disabled).toBe(true);
  expect(within(dialog).getByText("You can't give more than your own role can do.")).toBeTruthy();
});

test("a failed load shows the server's sentence, not empty tables", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ title: "Server error" }), { status: 500, headers: { "content-type": "application/problem+json" } })));
  render(Roles);
  expect(await screen.findByRole("alert")).toBeTruthy();
  expect(screen.queryByRole("table")).toBeNull();
});

test("without the ability the roles route fetches nothing", async () => {
  vi.stubGlobal("fetch", vi.fn());
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
  render(Roles);
  expect(screen.getByRole("heading", { level: 1, name: "Roles" })).toBeTruthy();
  expect(await screen.findByText("You don't have permission to manage users.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Dashboard" }).getAttribute("href")).toBe("/admin/");
  // Your own account is on the users routes' refusal, not this one.
  expect(screen.queryByText(/Change your own account/)).toBeNull();
  expect(fetch).not.toHaveBeenCalled();
});

// Row actions (D12): Edit and Delete for a custom role you may change, View past your reach.
const dialogs = () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
};
const problem = (status: number, detail: string) => new Response(JSON.stringify({ status, title: "Refused", detail }), { status, headers: { "content-type": "application/problem+json" } });
const ALL = { content: "all", schemas: true, users: true } as const;
const said = (text: string) => screen.getAllByRole("status").filter((s) => s.textContent === text);
const custom = () => screen.findByRole("table", { name: "Custom" });
const unused: Role = { ...reviewer, abilities: { content: "read", schemas: false, users: false }, holders: 0 };
const asAdmin = () => (session.me = { id: "u1", email: "a@example.com", role: "admin", abilities: ALL });
/** Roles from `docs()`, and each DELETE answered by `del`. */
const serveDelete = (docs: () => Role[], del: () => Response) =>
  vi.stubGlobal(
    "fetch",
    vi.fn(async (_url: string, init?: RequestInit) => (init?.method === "DELETE" ? del() : answer({ docs: docs() }))),
  );

test("a held role offers no Delete and says why", async () => {
  asAdmin();
  serve([...builtIn, reviewer, { ...unused, slug: "night", name: "Night", holders: 3 }]);
  render(Roles);
  const table = await custom();
  expect(within(table).getByRole("button", { name: "Edit Reviewer" })).toBeTruthy();
  expect(within(table).queryByRole("button", { name: "Delete Reviewer" })).toBeNull();
  expect(table.textContent).toContain("1 person has this role. Give them another role first.");
  expect(table.textContent).toContain("3 people have this role. Give them another role first.");
  // Built-in rows have no actions at all.
  expect(within(screen.getByRole("table", { name: "Built in" })).queryByRole("button")).toBeNull();
});

test("a role a rule names says where, for a Schemas holder", async () => {
  asAdmin();
  session.access = { collections: {}, globals: {}, schemas: true, users: true };
  session.schemas = [
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", labels: { singular: "Post", plural: "Posts" }, fields: [], access: { read: { role: "reviewer" } } } },
  ] as unknown as typeof session.schemas;
  serve([...builtIn, unused]);
  render(Roles);
  const table = await custom();
  expect(within(table).queryByRole("button", { name: "Delete Reviewer" })).toBeNull();
  expect(table.textContent).toContain("Access rules in Posts name this role. Change them first.");
  expect(within(table).getByRole("link", { name: "Posts" }).getAttribute("href")).toBe("/admin/content-types/edit/posts/?tab=settings");
  session.schemas = [];
});

test("a 409 for anyone else shows the server's sentence", async () => {
  dialogs();
  asAdmin();
  serveDelete(
    () => [...builtIn, unused],
    () => problem(409, "access rules in Posts name the role `reviewer`; change them first"),
  );
  render(Roles);
  await fireEvent.click(within(await custom()).getByRole("button", { name: "Delete Reviewer" }));
  const dialog = screen.getByRole("dialog", { name: "Delete the Reviewer role?" });
  expect(dialog.textContent).toContain("Nobody has it, and it can't be undone.");
  await fireEvent.click(within(dialog).getByRole("button", { name: "Delete Reviewer" }));
  // The Banner shows the server's backticks as code.
  await vi.waitFor(() => expect(within(dialog).getByRole("alert").textContent).toContain("access rules in Posts name the role reviewer; change them first"));
  expect(screen.getByRole("dialog")).toBe(dialog);
  // Cancel after a refusal reads the list again: what it showed was out of date.
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await vi.waitFor(() => expect(vi.mocked(fetch).mock.calls.filter((c) => String(c[0]) === "/api/admin/roles")).toHaveLength(2));
});

for (const status of [204, 404]) {
  test(`a delete answered ${status} reloads the list and says so once`, async () => {
    dialogs();
    asAdmin();
    let docs = [...builtIn, unused];
    serveDelete(
      () => docs,
      () => ((docs = builtIn), status === 204 ? new Response(null, { status }) : problem(404, "Not found")),
    );
    render(Roles);
    await fireEvent.click(within(await custom()).getByRole("button", { name: "Delete Reviewer" }));
    await fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete Reviewer" }));
    await vi.waitFor(() => expect(screen.queryByRole("table", { name: "Custom" })).toBeNull());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getAllByRole("status").filter((s) => s.textContent === "Deleted the Reviewer role.")).toHaveLength(1);
    expect(vi.mocked(fetch).mock.calls.map((c) => [String(c[0]), (c[1] as RequestInit | undefined)?.method ?? "GET"]).filter(([u]) => u!.startsWith("/api/admin/roles"))).toEqual([
      ["/api/admin/roles", "GET"],
      ["/api/admin/roles/reviewer", "DELETE"],
      ["/api/admin/roles", "GET"],
    ]);
    await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Roles" })));
  });
}

test("Edit opens the dialog on that role, and a role past your reach gets View", async () => {
  dialogs();
  // A manager: their own content and people; a role that changes content types is past them.
  session.me = { id: "u1", email: "a@example.com", role: "lead", abilities: { content: "own", schemas: false, users: true } };
  const big: Role = { ...unused, slug: "big", name: "Big", abilities: { content: "all", schemas: true, users: false } };
  serve([...builtIn, unused, big]);
  render(Roles);
  const table = await custom();
  expect(within(table).queryByRole("button", { name: "Edit Big" })).toBeNull();
  expect(within(table).queryByRole("button", { name: "Delete Big" })).toBeNull();
  const view = within(table).getByRole("button", { name: "View Big" });
  await fireEvent.click(view);
  let dialog = screen.getByRole("dialog", { name: "View role" });
  expect(within(dialog).getByText("Only an Admin can change this role.")).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await vi.waitFor(() => expect(document.activeElement).toBe(view));

  const edit = within(table).getByRole("button", { name: "Edit Reviewer" });
  await fireEvent.click(edit);
  dialog = screen.getByRole("dialog", { name: "Edit role" });
  expect((within(dialog).getByRole("textbox", { name: "Name" }) as HTMLInputElement).value).toBe("Reviewer");
  await fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await vi.waitFor(() => expect(said("Saved Reviewer.")).toHaveLength(1));
  await vi.waitFor(() => expect(document.activeElement).toBe(edit));
});

for (const last of [false, true])
  test(`a delete's opener is gone before its confirm closes, so focus stays where it's put: ${last ? "the heading" : "the next row"}`, async () => {
    dialogs();
    asAdmin();
    const night: Role = { ...unused, slug: "night", name: "Night" };
    let docs = last ? [...builtIn, unused] : [...builtIn, unused, night];
    serveDelete(
      () => docs,
      () => ((docs = docs.filter((r) => r.slug !== "reviewer")), new Response(null, { status: 204 })),
    );
    render(Roles);
    const opener = within(await custom()).getByRole("button", { name: "Delete Reviewer" });
    await fireEvent.click(opener);
    // A browser's <dialog> close puts focus back where it was before showModal (WebKit does it
    // after ours could run): here it does so at once, as the opener, if it's still there.
    const openerAtClose: boolean[] = [];
    HTMLDialogElement.prototype.close = function () {
      this.open = false;
      openerAtClose.push(opener.isConnected);
      if (opener.isConnected) opener.focus();
    };
    await fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete Reviewer" }));
    const target = () => (last ? screen.getByRole("heading", { level: 1, name: "Roles" }) : screen.getByRole("button", { name: "Edit Night" }));
    await vi.waitFor(() => expect(document.activeElement).toBe(target()));
    expect(openerAtClose).toEqual([false]);
    await new Promise((r) => setTimeout(r, 20));
    expect(document.activeElement).toBe(target());
  });

test("after a delete, focus goes to the next row's first action", async () => {
  dialogs();
  asAdmin();
  const night: Role = { ...unused, slug: "night", name: "Night" };
  let docs = [...builtIn, unused, night];
  serveDelete(
    () => docs,
    () => ((docs = [...builtIn, night]), new Response(null, { status: 204 })),
  );
  render(Roles);
  await fireEvent.click(within(await custom()).getByRole("button", { name: "Delete Reviewer" }));
  await fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete Reviewer" }));
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Edit Night" })));
  expect(said("Deleted the Reviewer role.")).toHaveLength(1);
});

test("an Admin whose abilities aren't known still changes any custom role", async () => {
  dialogs();
  session.me = { id: "u1", email: "a@example.com", role: "admin" };
  serve([...builtIn, { ...unused, abilities: ALL }]);
  render(Roles);
  const table = await custom();
  expect(within(table).getByRole("button", { name: "Delete Reviewer" })).toBeTruthy();
  await fireEvent.click(within(table).getByRole("button", { name: "Edit Reviewer" }));
  const dialog = screen.getByRole("dialog", { name: "Edit role" });
  expect(within(dialog).queryByText("Only an Admin can change this role.")).toBeNull();
  for (const box of within(dialog).getAllByRole("checkbox")) expect((box as HTMLInputElement).disabled).toBe(false);
  expect((within(dialog).getByRole("radio", { name: /Write and publish anything/ }) as HTMLInputElement).disabled).toBe(false);
});

test("taking Users from your own role ends on the permission text, with no banner left", async () => {
  dialogs();
  const mine: Role = { ...unused, slug: "lead", name: "Lead", abilities: { content: "own", schemas: false, users: true }, holders: 1 };
  session.me = { id: "u1", email: "a@example.com", role: "lead", abilities: mine.abilities };
  let lost = false;
  // Any alert at any moment, not just at the end: a refused read's banner must never flash.
  let alerted = false;
  const seen = new MutationObserver(() => (alerted ||= !!document.querySelector('[role="alert"]')));
  seen.observe(document.body, { childList: true, subtree: true });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const path = new URL(url, "https://cms.test").pathname;
      if (init?.method === "PUT") {
        lost = true;
        return answer({ ...mine, ...(JSON.parse(String(init.body)) as object) });
      }
      if (path === "/api/auth/me") return answer({ ...session.me, abilities: { ...mine.abilities, users: !lost } });
      // Slow, so a list read sent at once would be refused before access says why.
      if (path === "/api/access") return new Promise<Response>((done) => setTimeout(() => done(answer({ collections: {}, globals: {}, schemas: false, users: !lost })), 50));
      if (path === "/api/admin/collections") return answer({ docs: [] });
      return lost ? problem(403, "You don't have permission to do that.") : answer({ docs: [...builtIn, mine] });
    }),
  );
  render(Roles);
  await fireEvent.click(within(await custom()).getByRole("button", { name: "Edit Lead" }));
  const dialog = screen.getByRole("dialog", { name: "Edit role" });
  await fireEvent.click(within(dialog).getByRole("checkbox", { name: /Manage people and roles/ }));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  expect(await screen.findByText("You don't have permission to manage users.")).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.queryByRole("table")).toBeNull();
  // The page swapped under the focused button: its heading takes focus, not the whole page.
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Roles" })));
  seen.disconnect();
  expect(alerted).toBe(false);
  // Nothing read the list after the save: there was nothing it could show.
  expect(vi.mocked(fetch).mock.calls.filter((c) => String(c[0]) === "/api/admin/roles")).toHaveLength(1);
});

test("a refused read's banner doesn't outlive the access it was refused under", async () => {
  let calls = 0;
  // The first read fails; any later one never answers, so only the clear can take the banner away.
  vi.stubGlobal("fetch", vi.fn(() => (++calls === 1 ? Promise.resolve(problem(500, "Server error")) : new Promise<Response>(() => {}))));
  render(Roles);
  expect(await screen.findByRole("alert")).toBeTruthy();
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
  await screen.findByText("You don't have permission to manage users.");
  session.access = { collections: {}, globals: {}, schemas: false, users: true };
  await vi.waitFor(() => expect(calls).toBe(2));
  expect(screen.queryByRole("alert")).toBeNull();
});
