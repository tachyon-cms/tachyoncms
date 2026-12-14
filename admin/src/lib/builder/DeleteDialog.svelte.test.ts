// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { problemError } from "#lib/api/errors.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import type { DeletePreview } from "./changes.ts";
import DeleteDialog from "./DeleteDialog.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
vi.mock("#lib/session.svelte.ts", async (load) => ({ ...(await load<object>()), loadSession: vi.fn(async () => "ok"), announceSchemas: vi.fn() }));
vi.mock("$app/navigation", () => ({ goto: vi.fn() }));
const { request } = await import("#lib/api/client.ts");
const { goto } = await import("$app/navigation");
const { loadSession, announceSchemas } = await import("#lib/session.svelte.ts");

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
});

const open = () => render(DeleteDialog, { props: { schema: products.schema, version: 7, world, onclose: vi.fn() } });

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
