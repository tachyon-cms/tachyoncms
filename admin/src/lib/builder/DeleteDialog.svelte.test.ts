// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { problemError } from "#lib/api/errors.ts";
import type { Access, SchemaEntry } from "#lib/session.svelte.ts";
import type { DeletePreview } from "./changes.ts";
import DeleteDialog from "./DeleteDialog.svelte";
import { createDraft } from "./draft.svelte.ts";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
vi.mock("#lib/session.svelte.ts", async (load) => ({ ...(await load<object>()), loadSession: vi.fn(async () => "ok"), announceSchemas: vi.fn() }));
vi.mock("$app/navigation", () => ({ goto: vi.fn() }));
const { request } = await import("#lib/api/client.ts");
const { goto } = await import("$app/navigation");
const { loadSession, announceSchemas, session } = await import("#lib/session.svelte.ts");

let routes: Record<string, unknown[]>;
const on = (key: string, ...answers: unknown[]) => (routes[key] = [...(routes[key] ?? []), ...answers]);
const refuse = (status: number, problem: object) => () => {
  throw problemError(status, { title: "Refused", ...problem });
};
const sent = (method: string) => vi.mocked(request).mock.calls.filter(([m]) => m === method);

const entry = (slug: string, labels: { singular: string; plural: string }, fields: object[] = [], kind?: string): SchemaEntry => ({
  id: slug,
  schemaVersion: 7,
  schema: { slug, labels, fields: fields as never[], ...(kind ? { kind: kind as never } : {}) },
  builtin: false,
  dataOnly: [],
});
const products = entry("products", { singular: "Product", plural: "Products" }, [{ name: "title", type: "text" }]);
const posts = entry("posts", { singular: "Post", plural: "Posts" }, [{ name: "product", type: "relationship", relationTo: "products", label: "Product" }]);
const pages = entry("pages", { singular: "Page", plural: "Pages" }, [{ name: "featured", type: "relationship", relationTo: "products", label: "Featured product" }]);
const world = [products, posts, pages];
const counts = (p: Partial<DeletePreview> = {}): DeletePreview => ({ documents: 45, trashed: 3, versions: 310, files: 31, referrers: [], foldersWidened: [], foldersWidenedInTrash: [], ...p });
const PREVIEW = "POST /api/admin/collections/products/delete-preview";
const DELETE = "DELETE /api/admin/collections/products";

beforeEach(() => {
  routes = {};
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.mocked(request).mockImplementation(async (method, path) => {
    const next = routes[`${method} ${path.split("?")[0]}`]?.shift();
    if (next === undefined) throw new Error(`unexpected ${method} ${path}`);
    return (typeof next === "function" ? next() : next) as never;
  });
});
afterEach(() => {
  cleanup();
  vi.mocked(request).mockReset();
  vi.mocked(goto).mockReset();
  vi.mocked(loadSession).mockReset().mockResolvedValue("ok");
  vi.mocked(announceSchemas).mockReset();
  session.access = null;
  session.schemas = [];
});

/** The dialog over `entry` (Products, at version 7), with its draft. */
function open(entry = products) {
  const draft = createDraft(entry);
  const onentry = vi.fn();
  return { draft, onentry, ...render(DeleteDialog, { props: { draft, world, onclose: vi.fn(), onentry } }) };
}
const confirmBox = () => screen.findByRole("textbox", { name: 'Type "Products" to confirm' });
const deleteButton = () => screen.getByRole("button", { name: "Delete Products and everything in it" });
/** Types the name and presses Delete. */
async function confirmed() {
  await fireEvent.input(await confirmBox(), { target: { value: "Products" } });
  await fireEvent.click(deleteButton());
}
/** After a reload, the session holds `schemas` and whether this caller still has the Schemas ability. */
const reloadsAs = (schemas: boolean, left: SchemaEntry[] = []) =>
  vi.mocked(loadSession).mockImplementation(async () => {
    session.access = { schemas } as unknown as Access;
    session.schemas = left;
    return "ok";
  });
const job = (id: string, state: string, kind = "schema_delete") => ({ id, kind, state, attempts: 0, runAt: "2026-12-08T10:42:00Z", finishedAt: null, result: null });


test("the dialog counts what goes", async () => {
  on(PREVIEW, counts());
  open();
  expect(await screen.findByText("48 products (3 in the Trash), with 310 old versions")).toBeTruthy();
  expect(screen.getByText("31 files they hold")).toBeTruthy();
  expect(screen.getByText("Products disappears from the sidebar and the API (/api/products)")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Download the 45 live products as JSON" })).toBeTruthy();
});

test("referrers replace the delete button with links", async () => {
  on(PREVIEW, counts({ referrers: [{ slug: "pages", path: "featured" }, { slug: "posts", path: "product" }] }));
  open();
  const why = await screen.findByText(/links here/);
  expect(why.textContent).toBe("Pages › Featured product links here, and Posts › Product. Change those first.");
  expect(screen.getByRole("link", { name: "Posts › Product" }).getAttribute("href")).toBe("/admin/content-types/edit/posts/?tab=fields");
  expect(screen.getByRole("link", { name: "Pages › Featured product" }).getAttribute("href")).toBe("/admin/content-types/edit/pages/?tab=fields");
  expect(screen.queryByRole("button", { name: /^Delete Products/ })).toBeNull();
  expect(screen.queryByRole("textbox")).toBeNull();
});

test("a referrer that appears at delete time redraws the dialog", async () => {
  on(PREVIEW, counts());
  on(DELETE, refuse(409, { code: "referenced", referrers: [{ slug: "posts", path: "product" }] }));
  open();
  await fireEvent.input(await screen.findByRole("textbox", { name: 'Type "Products" to confirm' }), { target: { value: "Products" } });
  await fireEvent.click(screen.getByRole("button", { name: "Delete Products and everything in it" }));
  expect((await screen.findByText(/links here/)).textContent).toBe("Posts › Product links here. Change it first.");
  expect(screen.queryByRole("button", { name: /^Delete Products/ })).toBeNull();
  expect(goto).not.toHaveBeenCalled();
});

test("the typed confirm refuses with a message until it matches", async () => {
  on(PREVIEW, counts());
  on(DELETE, null);
  open();
  const box = await screen.findByRole("textbox", { name: 'Type "Products" to confirm' });
  const button = screen.getByRole("button", { name: "Delete Products and everything in it" });
  // Enabled-looking, with nothing typed: a press says why, and sends nothing.
  expect((button as HTMLButtonElement).disabled).toBe(false);
  await fireEvent.click(button);
  expect(screen.getByText('Type "Products" exactly to delete it.')).toBeTruthy();
  expect(box.getAttribute("aria-invalid")).toBe("true");
  expect(document.activeElement).toBe(box);
  await fireEvent.input(box, { target: { value: "products" } });
  await fireEvent.click(button);
  expect(sent("DELETE")).toHaveLength(0);
  await fireEvent.input(box, { target: { value: "Products" } });
  await fireEvent.click(button);
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(sent("DELETE").map(([, p]) => p)).toEqual(["/api/admin/collections/products?schemaVersion=7&confirm=true"]);
  expect(loadSession).toHaveBeenCalled();
  expect(announceSchemas).toHaveBeenCalled();
  expect(vi.mocked(goto).mock.calls[0]).toEqual(["/admin/content-types/", { state: { deleted: "Deleted Products." } }]);
});

test("a referrer with no field path says what kind of reference it is", async () => {
  on(PREVIEW, counts({ referrers: [{ slug: "posts", place: "access.read", message: "access.read names products, which won't exist" }] }));
  open();
  const why = await screen.findByText(/links here/);
  expect(why.textContent).toBe("Posts (access.read names products, which won't exist) links here. Change it first.");
  expect(screen.getByRole("link", { name: "Posts" }).getAttribute("href")).toBe("/admin/content-types/edit/posts/?tab=fields");
});

test("a big delete shows its job's states", async () => {
  vi.useFakeTimers();
  try {
    const job = (state: string) => ({ id: "j9", kind: "schema_delete", state, attempts: 0, runAt: "2026-12-08T10:42:00Z", finishedAt: null, result: null });
    on(PREVIEW, counts());
    on(DELETE, { job: job("queued") });
    on("GET /api/admin/jobs/j9", job("queued"), job("running"), job("done"));
    reloadsAs(true);
    open();
    await vi.waitFor(() => screen.getByRole("textbox", { name: 'Type "Products" to confirm' }));
    await fireEvent.input(screen.getByRole("textbox"), { target: { value: "Products" } });
    await fireEvent.click(screen.getByRole("button", { name: "Delete Products and everything in it" }));
    await vi.waitFor(() => expect(screen.getByText("This one is big, so it runs in the background. You can leave this page; it carries on.")).toBeTruthy());
    expect(screen.getByText("Waiting to start")).toBeTruthy();
    await vi.advanceTimersByTimeAsync(1000);
    expect(screen.getByText("Waiting to start")).toBeTruthy();
    await vi.advanceTimersByTimeAsync(1000);
    expect(screen.getByText("Running")).toBeTruthy();
    await vi.advanceTimersByTimeAsync(1000);
    await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  } finally {
    vi.useRealTimers();
  }
});

test("Enter sends the delete only once the name matches", async () => {
  on(PREVIEW, counts());
  on(DELETE, null);
  open();
  const box = await confirmBox();
  await fireEvent.input(box, { target: { value: "Product" } });
  await fireEvent.keyDown(box, { key: "Enter" });
  expect(sent("DELETE")).toHaveLength(0);
  expect(screen.getByText('Type "Products" exactly to delete it.')).toBeTruthy();
  // Enter that commits an input method's candidate isn't a confirm.
  await fireEvent.input(box, { target: { value: "Products" } });
  await fireEvent.keyDown(box, { key: "Enter", isComposing: true });
  expect(sent("DELETE")).toHaveLength(0);
  await fireEvent.keyDown(box, { key: "Enter" });
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(sent("DELETE")).toHaveLength(1);
});

test("while it deletes, there's no Cancel and no Delete, and focus is on what it says", async () => {
  on(PREVIEW, counts());
  on(DELETE, () => new Promise(() => {}));
  open();
  await confirmed();
  const status = await screen.findByText("Deleting Products…");
  expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  expect(screen.queryByRole("button", { name: /^Delete/ })).toBeNull();
  await vi.waitFor(() => expect(document.activeElement).toBe(status));
});

test("a global goes by its one name, in the title, the confirm and the API path", async () => {
  // Labels that differ, so the plural would show if it were used.
  const site = entry("site", { singular: "Site settings", plural: "Sites" }, [], "global");
  on("POST /api/admin/collections/site/delete-preview", counts({ documents: 1, trashed: 0, versions: 2, files: 0 }));
  on("DELETE /api/admin/collections/site", null);
  render(DeleteDialog, { props: { draft: createDraft(site), world: [...world, site], onclose: vi.fn(), onentry: vi.fn() } });
  expect(await screen.findByRole("heading", { name: "Delete Site settings?" })).toBeTruthy();
  expect(screen.getByText("Site settings disappears from the sidebar and the API (/api/globals/site)")).toBeTruthy();
  await fireEvent.input(screen.getByRole("textbox", { name: 'Type "Site settings" to confirm' }), { target: { value: "Site settings" } });
  await fireEvent.click(screen.getByRole("button", { name: "Delete Site settings and everything in it" }));
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(vi.mocked(goto).mock.calls[0][1]).toEqual({ state: { deleted: "Deleted Site settings." } });
});

test("the name and version are the stored ones, not the draft's edits; the notice too", async () => {
  on(PREVIEW, counts());
  on(DELETE, null);
  const draft = createDraft(products);
  draft.set(draft.schema, "labels", { singular: "Good", plural: "Goods" });
  render(DeleteDialog, { props: { draft, world, onclose: vi.fn(), onentry: vi.fn() } });
  expect(await screen.findByRole("heading", { name: "Delete Products?" })).toBeTruthy();
  await confirmed();
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(sent("DELETE")[0][1]).toBe("/api/admin/collections/products?schemaVersion=7&confirm=true");
  expect(vi.mocked(goto).mock.calls[0][1]).toEqual({ state: { deleted: "Deleted Products." } });
  // Gone: leaving doesn't ask about the edits.
  expect(draft.dirty).toBe(false);
});

test("a stale delete whose schema didn't change takes the new version and asks again", async () => {
  on(PREVIEW, counts(), counts({ documents: 46 }));
  on(DELETE, refuse(409, { code: "stale" }), null);
  on("GET /api/admin/collections/products", { ...products, schemaVersion: 9 });
  const { draft, onentry } = open();
  await confirmed();
  expect(await screen.findByText("Products was saved again since you opened this, with nothing in it changed. Check what goes and confirm again.")).toBeTruthy();
  // Never sent again on its own: the person confirmed version 7, not 9.
  expect(sent("DELETE")).toHaveLength(1);
  expect(draft.version).toBe(9);
  // The builder's copy follows the stored entry, as after a Reload.
  expect(onentry).toHaveBeenCalledWith({ ...products, schemaVersion: 9 });
  expect(await screen.findByText("49 products (3 in the Trash), with 310 old versions")).toBeTruthy();
  await fireEvent.click(deleteButton());
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(sent("DELETE").map(([, p]) => p)).toEqual([
    "/api/admin/collections/products?schemaVersion=7&confirm=true",
    "/api/admin/collections/products?schemaVersion=9&confirm=true",
  ]);
});

test("a stale delete whose schema changed says what changed and offers theirs", async () => {
  const theirs = { ...products, schemaVersion: 9, schema: { ...products.schema, fields: [...products.schema.fields, { name: "price", type: "number", label: "Price" }] } };
  on(PREVIEW, counts(), counts());
  on(DELETE, refuse(409, { code: "stale" }));
  on("GET /api/admin/collections/products", theirs);
  const { draft, onentry } = open();
  await confirmed();
  expect(await screen.findByText("Someone changed Products since you opened it: added Price.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Delete Products/ })).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "Reload their version" }));
  expect(draft.version).toBe(9);
  expect(draft.baseline).toEqual(theirs.schema);
  // The builder takes theirs as its stored entry too, as the review's Reload does.
  expect(onentry).toHaveBeenCalledWith(theirs);
  // Theirs, counted again, confirmed again.
  expect(await confirmBox()).toBeTruthy();
  expect((await confirmBox()).getAttribute("value") ?? "").toBe("");
  expect(sent("DELETE")).toHaveLength(1);
});

test("a lost answer: gone, for a caller who can still change schemas, is deleted", async () => {
  on(PREVIEW, counts());
  on(DELETE, () => {
    throw problemError(0, { title: "No answer" });
  });
  on("GET /api/admin/collections/products", refuse(404, {}));
  reloadsAs(true);
  open();
  await confirmed();
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(sent("DELETE")).toHaveLength(1);
});

test("a lost answer: a 404 to someone who lost the ability isn't a delete", async () => {
  on(PREVIEW, counts());
  on(DELETE, () => {
    throw problemError(0, { title: "No answer" });
  });
  on("GET /api/admin/collections/products", refuse(404, {}));
  reloadsAs(false);
  open();
  await confirmed();
  expect(await screen.findByText("The server didn't answer. Check your connection, then try again.")).toBeTruthy();
  expect(goto).not.toHaveBeenCalled();
});

test("a lost answer: its own queued delete is followed", async () => {
  vi.useFakeTimers();
  try {
    on(PREVIEW, counts());
    on(DELETE, () => {
      throw problemError(0, { title: "No answer" });
    });
    on("GET /api/admin/collections/products", { ...products, pendingJob: job("j2", "running") });
    on("GET /api/admin/jobs/j2", job("j2", "done"));
    reloadsAs(true);
    open();
    await vi.waitFor(() => screen.getByRole("textbox"));
    await confirmed();
    await vi.advanceTimersByTimeAsync(1000);
    await vi.waitFor(() => expect(goto).toHaveBeenCalled());
    expect(sent("DELETE")).toHaveLength(1);
  } finally {
    vi.useRealTimers();
  }
});

test.each([
  ["another kind of job", () => ({ ...products, pendingJob: job("j3", "running", "schema_change") })],
  ["no job", () => products],
  ["an error", refuse(500, {})],
])("a lost answer with %s is a network error, sent once", async (_, answer) => {
  on(PREVIEW, counts());
  on(DELETE, () => {
    throw problemError(0, { title: "No answer" });
  });
  on("GET /api/admin/collections/products", answer);
  // Were another kind of job followed, it would end and the dialog would move on.
  on("GET /api/admin/jobs/j3", job("j3", "done"));
  reloadsAs(true, [products]);
  open();
  await confirmed();
  expect(await screen.findByText("The server didn't answer. Check your connection, then try again.")).toBeTruthy();
  await new Promise((r) => setTimeout(r, 1100));
  expect(sent("GET").filter(([, p]) => p.startsWith("/api/admin/jobs/"))).toEqual([]);
  expect(sent("DELETE")).toHaveLength(1);
  expect(goto).not.toHaveBeenCalled();
});

test("a DELETE answered 404 is done, for a caller who can still change schemas", async () => {
  on(PREVIEW, counts());
  on(DELETE, refuse(404, {}));
  reloadsAs(true);
  open();
  await confirmed();
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
});

test("a DELETE answered queued follows that job", async () => {
  vi.useFakeTimers();
  try {
    on(PREVIEW, counts());
    on(DELETE, refuse(409, { code: "queued", job: "j4" }));
    // Read once to see it's a delete, then followed.
    on("GET /api/admin/jobs/j4", job("j4", "running"), job("j4", "running"), job("j4", "done"));
    reloadsAs(true);
    open();
    await vi.waitFor(() => screen.getByRole("textbox"));
    await confirmed();
    await vi.advanceTimersByTimeAsync(1000);
    expect(screen.getByText("Running")).toBeTruthy();
    await vi.advanceTimersByTimeAsync(1000);
    await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  } finally {
    vi.useRealTimers();
  }
});

test("leaving while a big delete runs still reloads the session and tells other tabs when it ends", async () => {
  vi.useFakeTimers();
  try {
    on(PREVIEW, counts());
    on(DELETE, { job: job("j5", "queued") });
    on("GET /api/admin/jobs/j5", job("j5", "running"), job("j5", "done"));
    reloadsAs(true);
    const { unmount } = open();
    await vi.waitFor(() => screen.getByRole("textbox"));
    await confirmed();
    await vi.waitFor(() => screen.getByText("Waiting to start"));
    unmount();
    await vi.advanceTimersByTimeAsync(2000);
    await vi.waitFor(() => expect(announceSchemas).toHaveBeenCalled());
    expect(loadSession).toHaveBeenCalled();
    expect(goto).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

test("a DELETE refused as queued behind someone's change isn't taken for a delete", async () => {
  vi.useFakeTimers();
  try {
    on(PREVIEW, counts());
    on(DELETE, refuse(409, { code: "queued", job: "j7", detail: "A change to products is already queued." }));
    on("GET /api/admin/jobs/j7", job("j7", "running", "schema_change"), job("j7", "done", "schema_change"));
    reloadsAs(true, [products]);
    const { draft } = open();
    draft.set(draft.schema, "labels", { singular: "Good", plural: "Goods" });
    await vi.waitFor(() => screen.getByRole("textbox"));
    await confirmed();
    await vi.advanceTimersByTimeAsync(3000);
    await vi.waitFor(() => expect(screen.getByText(/already queued/)).toBeTruthy());
    expect(goto).not.toHaveBeenCalled();
    expect(draft.dirty).toBe(true);
    expect(sent("GET").filter(([, p]) => p === "/api/admin/jobs/j7")).toHaveLength(1);
  } finally {
    vi.useRealTimers();
  }
});

test("a delete job that ends with the type still there isn't a delete", async () => {
  vi.useFakeTimers();
  try {
    on(PREVIEW, counts());
    on(DELETE, { job: job("j8", "queued") });
    on("GET /api/admin/jobs/j8", job("j8", "done"));
    reloadsAs(true, [products]);
    const { draft } = open();
    draft.set(draft.schema, "labels", { singular: "Good", plural: "Goods" });
    await vi.waitFor(() => screen.getByRole("textbox"));
    await confirmed();
    await vi.advanceTimersByTimeAsync(1000);
    await vi.waitFor(() => expect(screen.getByText("Products is still there. Check it, then try again.")).toBeTruthy());
    expect(goto).not.toHaveBeenCalled();
    expect(draft.dirty).toBe(true);
  } finally {
    vi.useRealTimers();
  }
});

test.each([
  ["lost the ability", false, []],
  ["still lists the type", true, [products]],
])("a DELETE answered 404 to a caller whose session %s isn't a delete", async (_, schemas, left) => {
  on(PREVIEW, counts());
  on(DELETE, refuse(404, { title: "Not Found" }));
  reloadsAs(schemas as boolean, left as SchemaEntry[]);
  open();
  await confirmed();
  expect(await screen.findByText(/Not Found|not found/)).toBeTruthy();
  expect(goto).not.toHaveBeenCalled();
});

test("a lost answer's 404 while the session still lists the type isn't a delete", async () => {
  on(PREVIEW, counts());
  on(DELETE, () => {
    throw problemError(0, { title: "No answer" });
  });
  on("GET /api/admin/collections/products", refuse(404, {}));
  reloadsAs(true, [products]);
  open();
  await confirmed();
  expect(await screen.findByText("The server didn't answer. Check your connection, then try again.")).toBeTruthy();
  expect(goto).not.toHaveBeenCalled();
});

test("two presses at once send one delete", async () => {
  on(PREVIEW, counts());
  on(DELETE, null, null);
  open();
  await fireEvent.input(await confirmBox(), { target: { value: "Products" } });
  const button = deleteButton();
  // Two in one task, before anything redraws: the second meets the first under way.
  button.click();
  button.click();
  await vi.waitFor(() => expect(goto).toHaveBeenCalled());
  expect(sent("DELETE")).toHaveLength(1);
});

describe("Reload their version", () => {
  const theirs = { ...products, schemaVersion: 9, schema: { ...products.schema, fields: [...products.schema.fields, { name: "price", type: "number", label: "Price" }] } };
  async function stale() {
    on(PREVIEW, counts(), counts());
    on(DELETE, refuse(409, { code: "stale" }));
    on("GET /api/admin/collections/products", theirs);
    const opened = open();
    opened.draft.set(opened.draft.schema.fields[0], "label", "Name");
    await confirmed();
    await screen.findByText("Someone changed Products since you opened it: added Price.");
    return opened;
  }
  afterEach(() => vi.restoreAllMocks());

  test("asks before discarding unsaved edits, and keeps them on No", async () => {
    const ask = vi.spyOn(window, "confirm").mockReturnValue(false);
    const { draft, onentry } = await stale();
    await fireEvent.click(screen.getByRole("button", { name: "Reload their version" }));
    expect(ask).toHaveBeenCalledWith("Discard your changes?");
    expect(draft.version).toBe(7);
    expect(draft.dirty).toBe(true);
    expect(onentry).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Reload their version" })).toBeTruthy();
  });

  test("on Yes takes theirs, and the name must be typed again", async () => {
    vi.spyOn(window, "confirm").mockReturnValue(true);
    const { draft } = await stale();
    await fireEvent.click(screen.getByRole("button", { name: "Reload their version" }));
    expect(draft.version).toBe(9);
    expect(((await confirmBox()) as HTMLInputElement).value).toBe("");
    await fireEvent.click(deleteButton());
    expect(screen.getByText('Type "Products" exactly to delete it.')).toBeTruthy();
    expect(sent("DELETE")).toHaveLength(1);
  });
});
