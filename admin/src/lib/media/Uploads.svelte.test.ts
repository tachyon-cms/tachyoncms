// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, session, type Schema } from "#lib/session.svelte.ts";
import { FORM, type FormContext } from "#lib/fields/props.ts";
import Uploads from "./Uploads.svelte";
import { sendFile } from "./upload.ts";

vi.mock("./upload.ts", async (actual) => ({ ...(await actual<typeof import("./upload.ts")>()), sendFile: vi.fn() }));
const send = vi.mocked(sendFile);
type Opts = Parameters<typeof sendFile>[3];

const png = (name: string) => new File(["x"], name, { type: "image/png" });
const pics = (extra: Partial<Schema> = {}): Schema => ({ slug: "pics", fields: [], upload: { bulkUpload: true }, ...extra });

/** Picks `files` through the real file input, as the picker would. */
async function pick(...files: File[]) {
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: files, configurable: true });
  await fireEvent.change(input);
}

/** A send that settles when the test says, and fails as an abort when its signal fires. */
function deferred() {
  const calls: { file: File; opts: Opts; done: () => void; fail: (e: unknown) => void }[] = [];
  send.mockImplementation(
    (_slug, file, _data, opts) =>
      new Promise((resolve, reject) => {
        opts.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
        calls.push({ file, opts, done: () => resolve({ id: file.name }), fail: reject });
      }),
  );
  return calls;
}

beforeEach(() => {
  session.access = { collections: { pics: { create: true, fields: { alt: { create: true } } } }, globals: {}, schemas: false, users: false } as unknown as Access;
});
afterEach(() => {
  cleanup();
  send.mockReset();
  session.access = null;
});

test("one queue: files picked while others go wait their turn", async () => {
  const calls = deferred();
  render(Uploads, { schema: pics(), onuploaded: vi.fn() });
  await pick(png("a.png"));
  await pick(png("b.png"), png("c.png"));
  await vi.waitFor(() => expect(calls).toHaveLength(1));
  expect(calls[0].file.name).toBe("a.png");
  calls[0].done();
  await vi.waitFor(() => expect(calls).toHaveLength(2));
  calls[1].done();
  await vi.waitFor(() => expect(calls).toHaveLength(3));
  expect(calls.map((c) => c.file.name)).toEqual(["a.png", "b.png", "c.png"]);
  calls[2].done();
  // One summary for everything picked while the queue was busy.
  expect(await screen.findByText("3 uploaded.")).toBeTruthy();
});

test("once the file is sent, Cancel gives way to Making sizes…", async () => {
  const calls = deferred();
  render(Uploads, { schema: pics(), onuploaded: vi.fn() });
  await pick(png("big.png"));
  await vi.waitFor(() => expect(calls).toHaveLength(1));
  expect(screen.getByRole("button", { name: "Cancel upload of big.png" })).toBeTruthy();
  calls[0].opts.onProgress(10, 10);
  await tick();
  // The server may have stored it by now; a cancel would leave a file that says "cancelled".
  expect(screen.queryByRole("button", { name: "Cancel upload of big.png" })).toBeNull();
  expect(screen.getByText("Making sizes…")).toBeTruthy();
});

test("a cancel still reads the list again, in case the server kept the file", async () => {
  const calls = deferred();
  const onuploaded = vi.fn();
  render(Uploads, { schema: pics(), onuploaded });
  await pick(png("slow.png"));
  await vi.waitFor(() => expect(calls).toHaveLength(1));
  await fireEvent.click(screen.getByRole("button", { name: "Cancel upload of slow.png" }));
  expect(await screen.findByText("slow.png cancelled")).toBeTruthy();
  expect(onuploaded).toHaveBeenCalled();
});

test("held for a sign-in, the file can still be cancelled", async () => {
  const calls = deferred();
  render(Uploads, { schema: pics(), onuploaded: vi.fn() });
  await pick(png("held.png"));
  await vi.waitFor(() => expect(calls).toHaveLength(1));
  calls[0].opts.onProgress(10, 10);
  calls[0].opts.onHold?.();
  await tick();
  expect(screen.getByRole("listitem").textContent).toContain("Waiting for you to sign in again");
  // The status line says so too, not "Uploading held.png…".
  expect(screen.getByRole("status").textContent).toBe("Waiting for you to sign in again");
  expect(screen.getByRole("button", { name: "Cancel upload of held.png" })).toBeTruthy();
});

test("the details form takes focus as it opens, and gives it back to the file input", async () => {
  send.mockResolvedValue({ id: "x" });
  render(Uploads, { schema: pics({ fields: [{ name: "alt", type: "text", required: true }] }), onuploaded: vi.fn() });
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  await pick(png("cat.png"));
  await tick();
  expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Details for 1 file" }));
  await fireEvent.click(screen.getByRole("button", { name: "Don't upload" }));
  await tick();
  expect(document.activeElement).toBe(input);

  await pick(png("dog.png"));
  await tick();
  await fireEvent.input(screen.getByLabelText(/Alt/), { target: { value: "A dog" } });
  await fireEvent.click(screen.getByRole("button", { name: "Upload 1 file" }));
  await tick();
  expect(document.activeElement).toBe(input);
  await vi.waitFor(() => expect(send).toHaveBeenCalledWith("pics", expect.objectContaining({ name: "dog.png" }), { alt: "A dog" }, expect.anything()));
});

test("inside a folder the caller can't file into, the zone says where files go", () => {
  render(Uploads, { schema: pics(), onuploaded: vi.fn(), note: "Files go to All pictures, not this folder." });
  expect(screen.getByText("Files go to All pictures, not this folder.")).toBeTruthy();
});

test("a file's own link field searches as the file's, not as the form the library opened from", async () => {
  const urls: string[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      urls.push(decodeURIComponent(url));
      return new Response(JSON.stringify({ docs: [], hasNextPage: false }), { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  const category = { name: "category", type: "relationship", relationTo: "tags", required: true };
  const schema = pics({ fields: [category] });
  const entry = (s: Schema) => ({ id: s.slug, schemaVersion: 1, schema: s, builtin: false, dataOnly: [] });
  session.schemas = [entry(schema), entry({ slug: "posts", fields: [category] }), entry({ slug: "tags", fields: [{ name: "name", type: "text" }], admin: { useAsTitle: "name" } })];
  session.access = {
    collections: { pics: { create: true, fields: { category: { create: true } } }, tags: { read: true, fields: { name: { read: true } } } },
    globals: {},
    schemas: false,
    users: false,
  } as unknown as Access;
  // A post's form, whose own field has the same name.
  const outer: FormContext = { mode: "edit", links: new SvelteMap(), fields: [category], schemas: session.schemas, invalid: new SvelteMap(), source: "posts", doc: () => ({}) };
  try {
    render(Uploads, { props: { schema, onuploaded: vi.fn() }, context: new Map([[FORM, outer]]) });
    await pick(png("cat.png"));
    await fireEvent.input(await screen.findByRole("combobox", { name: /^Category/ }), { target: { value: "ne" } });
    await vi.waitFor(() => expect(urls.some((u) => u.startsWith("/api/tags"))).toBe(true));
    expect(urls.find((u) => u.startsWith("/api/tags"))).toContain("linkedFrom=pics.category");
  } finally {
    vi.unstubAllGlobals();
    session.schemas = [];
  }
});
