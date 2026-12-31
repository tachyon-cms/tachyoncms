// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import Builder from "./Builder.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
vi.mock("#lib/session.svelte.ts", async (load) => ({ ...(await load<object>()), loadSession: vi.fn(async () => "ok"), announceSchemas: vi.fn() }));
vi.mock("$app/navigation", () => ({ beforeNavigate: vi.fn(), goto: vi.fn() }));
vi.mock("$app/state", () => ({ page: { url: new URL("https://x.test/admin/content-types/edit/posts/") } }));
// The editor view's props are what the builder holds as the stored entry and the world.
vi.mock("./EditorView.svelte", async () => ({ default: (await import("./fixtures/ViewSpy.svelte")).default }));
const { request } = await import("#lib/api/client.ts");
// The component imports this on first use. Loaded here, a slow runner compiling it can't
// outlast a findBy wait.
await import("./ReviewDialog.svelte");

const posts = (version: number, fields: { name: string; label: string }[]): SchemaEntry => ({
  id: "posts",
  schemaVersion: version,
  schema: { slug: "posts", labels: { singular: "Post", plural: "Posts" }, fields: fields.map((f) => ({ ...f, type: "text" })) },
  builtin: false,
  dataOnly: [],
});
const preview = { diff: { changes: [] }, documents: 0, invalid: 0, examples: [], duplicates: [], needsConfirmation: false, cleared: 0, indexes: { create: [], drop: [] }, pruned: 0, holdingFiles: 0, holding: {} };
const title = { name: "title", label: "Title" };
let seen: { baseline: SchemaEntry | null; world: SchemaEntry[] };

beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  Element.prototype.scrollIntoView = vi.fn();
  (globalThis as { viewSpy?: unknown }).viewSpy = (baseline: SchemaEntry | null, world: SchemaEntry[]) => (seen = { baseline, world });
});
afterEach(cleanup);

/** The stored entry the builder holds now, as a version per place it's kept. */
const versions = () => [seen.baseline?.schemaVersion, seen.world.find((e) => e.schema.slug === "posts")?.schemaVersion];


test("the builder's stored entry and world follow a save, theirs reviewed, and theirs reloaded", async () => {
  let stored = posts(1, [title]);
  const answers: Record<string, () => unknown> = {};
  vi.mocked(request).mockImplementation(async (m, path) => {
    const key = `${m} ${path}`;
    if (answers[key]) return answers[key]() as never;
    if (path === "/api/admin/collections") return { docs: [stored] } as never;
    return stored as never;
  });
  render(Builder, { slug: "posts" });
  await vi.waitFor(() => expect(versions()).toEqual([1, 1]));

  // A save: the answer is what's stored now.
  answers["POST /api/admin/collections/posts/preview"] = () => preview;
  answers["PUT /api/admin/collections/posts"] = () => ({ collection: posts(2, [{ name: "title", label: "Heading" }]), preview });
  await fireEvent.click(screen.getByRole("button", { name: /^Title, / }));
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Heading" } });
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  await fireEvent.click(await screen.findByRole("button", { name: "Save changes" }));
  await vi.waitFor(() => expect(versions()).toEqual([2, 2]));

  // Someone else saved: reviewing mine against theirs stands on theirs.
  stored = posts(3, [{ name: "title", label: "Heading" }, { name: "rating", label: "Rating" }]);
  answers["POST /api/admin/collections/posts/preview"] = () => {
    delete answers["POST /api/admin/collections/posts/preview"];
    throw new ApiError({ status: 409, title: "Conflict", code: "stale" });
  };
  await screen.findByRole("button", { name: "No changes" });
  await fireEvent.click(screen.getByRole("button", { name: /^Heading, / }));
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Name" } });
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  answers["POST /api/admin/collections/posts/preview"] = () => preview;
  await fireEvent.click(await screen.findByRole("button", { name: "Review mine against theirs" }));
  await vi.waitFor(() => expect(versions()).toEqual([3, 3]));
  await fireEvent.click(await screen.findByRole("button", { name: "Back to editing" }));

  // And again: reloading theirs stands on theirs too.
  stored = posts(4, [title]);
  answers["POST /api/admin/collections/posts/preview"] = () => {
    throw new ApiError({ status: 409, title: "Conflict", code: "stale" });
  };
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Label" } });
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  vi.spyOn(window, "confirm").mockReturnValue(true);
  await fireEvent.click(await screen.findByRole("button", { name: "Reload their version" }));
  await vi.waitFor(() => expect(versions()).toEqual([4, 4]));
});
