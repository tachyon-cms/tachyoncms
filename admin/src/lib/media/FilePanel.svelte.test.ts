// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import { createForm } from "#lib/form/form.svelte.ts";
import { type Field, type Schema, type SchemaEntry, session } from "#lib/session.svelte.ts";
import FilePanel from "./FilePanel.svelte";

const ID = "0193a5b2-7c1d-7000-8000-00000000000a";
// As the server lists them (`built_in_fields_json`, as in `edit/fixtures/permalink.json`): what it
// sets from the file is read-only; what it works out on read is computed as well.
const text = (name: string, computed = false): Field => ({ name, type: "text", builtin: true, admin: { readOnly: true }, ...(computed && { computed: true }) });
const num = (name: string): Field => ({ name, type: "number", builtin: true, admin: { readOnly: true } });
const entry = (upload: Record<string, unknown> = {}): SchemaEntry => ({
  id: "pics",
  schemaVersion: 1,
  builtin: false,
  schema: { slug: "pics", fields: [{ name: "alt", type: "text" }], upload: { mimeTypes: ["image/*"], filesizeLimit: 1000, imageSizes: [{ name: "thumbnail" }], ...upload } },
  dataOnly: [
    text("filename"),
    text("mimeType"),
    num("filesize"),
    num("width"),
    num("height"),
    text("url", true),
    text("thumbnailURL", true),
    { name: "sizes", type: "group", builtin: true, admin: { readOnly: true }, fields: [{ name: "thumbnail", type: "group", builtin: true, fields: [text("url", true), num("width"), num("height"), text("filename")] }] },
  ],
});
const stored = {
  id: ID,
  alt: "A cat",
  filename: "cat.png",
  mimeType: "image/png",
  filesize: 12_345,
  width: 800,
  height: 600,
  url: "/api/pics/file/cat.png",
  thumbnailURL: "/api/pics/file/cat-300x300.png",
  sizes: { thumbnail: { url: "/api/pics/file/cat-300x300.png", width: 300, height: 225, filename: "cat-300x300.png" } },
  updatedAt: "2026-12-05T10:00:00.000Z",
};
const schemaOf = (upload?: Record<string, unknown>): Schema => entry(upload).schema;

async function choose(file: File) {
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [file], configurable: true });
  await fireEvent.change(input);
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test("panel never sends computed fields", async () => {
  const form = createForm(entry(), stored, "edit", () => session.schemas);
  const sent = form.beginSave();
  // A replace's answer: the server set a new file, its sizes and its address.
  const answer = {
    ...stored,
    filename: "dog.png",
    filesize: 999,
    width: 1024,
    height: 768,
    url: "/api/pics/file/dog.png",
    thumbnailURL: "/api/pics/file/dog-300x300.png",
    sizes: { thumbnail: { url: "/api/pics/file/dog-300x300.png", width: 300, height: 225, filename: "dog-300x300.png" } },
    updatedAt: "2026-12-05T10:01:00.000Z",
  };
  await form.markSaved(answer, sent);
  expect(form.updatedAt).toBe(answer.updatedAt);
  expect(form.patch()).toEqual({});
  expect(form.dirty).toBe(false);
  // Even values that differ from what was read are never sent: the server sets them.
  Object.assign(form.values, {
    filename: "x.png",
    mimeType: "image/gif",
    filesize: 1,
    width: 1,
    height: 1,
    url: "/elsewhere",
    thumbnailURL: "/elsewhere-t",
    sizes: { thumbnail: { url: "/x", width: 1, height: 1, filename: "x-t.png" } },
  });
  expect(form.patch()).toEqual({});
  // The panel shows the new file and gives no control over what the server works out.
  render(FilePanel, { schema: schemaOf(), doc: form.baseline, mode: "edit", readOnly: false, onreplace: vi.fn() });
  expect(screen.getByText("dog.png")).toBeTruthy();
  expect(document.querySelectorAll("input:not([type=file]):not([readonly]), textarea, select")).toHaveLength(0);
});

test("the panel shows the file's details, sizes and a URL that copies", async () => {
  const writeText = vi.fn(async () => {});
  vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText } });
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: false, onreplace: vi.fn() });
  expect(screen.getByRole("img", { name: "A cat" }).getAttribute("src")).toBe(stored.url);
  expect(screen.getByText("cat.png")).toBeTruthy();
  expect(screen.getByText("image/png")).toBeTruthy();
  expect(screen.getByText("12.3 KB")).toBeTruthy();
  expect(screen.getByText("800 × 600 px")).toBeTruthy();
  expect(screen.getByText(/thumbnail/).closest("li")?.textContent).toContain("300 × 225 px");
  await fireEvent.click(screen.getByRole("button", { name: "Copy URL" }));
  expect(writeText).toHaveBeenCalledWith(new URL(stored.url, location.href).href);
  expect((await screen.findByRole("status")).textContent).toContain("Copied");
});

test("a file that isn't an image shows its type and an Open file link", () => {
  const doc = { ...stored, filename: "menu.pdf", mimeType: "application/pdf", url: "/api/pics/file/menu.pdf", thumbnailURL: null, width: null, height: null, sizes: {} };
  render(FilePanel, { schema: schemaOf(), doc, mode: "edit", readOnly: false, onreplace: vi.fn() });
  expect(screen.queryByRole("img")).toBeNull();
  const open = screen.getByRole("link", { name: /Open file/ });
  expect(open.getAttribute("href")).toBe(doc.url);
  expect(open.getAttribute("rel")).toContain("noopener");
});

test("a replacement refused before sending keeps the old file", async () => {
  const onreplace = vi.fn();
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: false, onreplace });
  await choose(new File(["%PDF"], "menu.pdf", { type: "application/pdf" }));
  expect(screen.getByRole("alert").textContent).toBe("menu.pdf is application/pdf; this collection takes image/*.");
  await choose(new File(["x".repeat(2000)], "huge.png", { type: "image/png" }));
  expect(screen.getByRole("alert").textContent).toContain("huge.png is 2,000 bytes");
  expect(onreplace).not.toHaveBeenCalled();
  expect(screen.getByText("cat.png")).toBeTruthy();
});

test("a replacement sends the file; once sent, Cancel gives way to Making sizes…", async () => {
  let finish: (ok: boolean) => void = () => {};
  let progress: (loaded: number, total: number) => void = () => {};
  const onreplace = vi.fn((_file: File, opts: { onProgress: (l: number, t: number) => void }) => {
    progress = opts.onProgress;
    return new Promise<boolean>((r) => (finish = r));
  });
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: false, onreplace });
  await choose(new File(["x"], "dog.png", { type: "image/png" }));
  expect(onreplace).toHaveBeenCalledOnce();
  expect(await screen.findByRole("button", { name: /Cancel/ })).toBeTruthy();
  progress(1, 1);
  expect(await screen.findByText("Making sizes…")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /Cancel/ })).toBeNull();
  finish(true);
  expect(await screen.findByText("File replaced.")).toBeTruthy();
});

test("a refusal from the server shows in the panel", async () => {
  const onreplace = vi.fn(async () => {
    throw new Error("boom");
  });
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: false, onreplace });
  await choose(new File(["x"], "dog.png", { type: "image/png" }));
  expect((await screen.findByRole("alert")).textContent).toMatch(/^Not replaced:/);
  expect(screen.getByText("cat.png")).toBeTruthy();
});

test("hideRemoveFile, or no right to change it, leaves no Replace file", () => {
  render(FilePanel, { schema: schemaOf({ hideRemoveFile: true }), doc: stored, mode: "edit", readOnly: false, onreplace: vi.fn() });
  expect(screen.queryByText("Replace file")).toBeNull();
  cleanup();
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: true, onreplace: vi.fn() });
  expect(screen.queryByText("Replace file")).toBeNull();
});

test("create: a chosen file shows, checked first; hideFileInputOnCreate hides the input", async () => {
  render(FilePanel, { schema: schemaOf(), doc: {}, mode: "create", readOnly: false });
  await choose(new File(["%PDF"], "menu.pdf", { type: "application/pdf" }));
  expect(screen.getByRole("alert").textContent).toContain("menu.pdf is application/pdf");
  expect(screen.queryByText("menu.pdf")).toBeNull();
  await choose(new File(["x"], "cat.png", { type: "image/png" }));
  expect(screen.getByText("cat.png")).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
  cleanup();
  render(FilePanel, { schema: schemaOf({ hideFileInputOnCreate: true }), doc: {}, mode: "create", readOnly: false });
  expect(document.querySelector('input[type="file"]')).toBeNull();
});

test("create: the file input is described by the panel's errors", () => {
  render(FilePanel, { schema: schemaOf(), doc: {}, mode: "create", readOnly: false, errors: ["Choose a file to upload"] });
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  const ids = (input.getAttribute("aria-describedby") ?? "").split(" ");
  expect(ids.map((id) => document.getElementById(id)?.textContent).join(" ")).toContain("Choose a file to upload");
  expect(input.getAttribute("aria-invalid")).toBe("true");
});

test("Edit image is offered for an image the server sizes, with crop or focal point on", () => {
  const edit = { onreplace: vi.fn(), onedit: vi.fn() };
  const offered = () => !!screen.queryByRole("button", { name: "Edit image" });
  render(FilePanel, { schema: schemaOf({ crop: true, focalPoint: true }), doc: stored, mode: "edit", readOnly: false, ...edit });
  expect(offered()).toBe(true);
  cleanup();
  // The server's default for both is on.
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: false, ...edit });
  expect(offered()).toBe(true);
  cleanup();
  render(FilePanel, { schema: schemaOf({ crop: false, focalPoint: false }), doc: stored, mode: "edit", readOnly: false, ...edit });
  expect(offered()).toBe(false);
  cleanup();
  // An SVG is an image the server can't cut or size.
  const svg = { ...stored, filename: "logo.svg", mimeType: "image/svg+xml", url: "/api/pics/file/logo.svg", sizes: {} };
  render(FilePanel, { schema: schemaOf(), doc: svg, mode: "edit", readOnly: false, ...edit });
  expect(offered()).toBe(false);
  cleanup();
  const pdf = { ...stored, filename: "menu.pdf", mimeType: "application/pdf", url: "/api/pics/file/menu.pdf", width: null, height: null, sizes: {} };
  render(FilePanel, { schema: schemaOf(), doc: pdf, mode: "edit", readOnly: false, ...edit });
  expect(offered()).toBe(false);
  cleanup();
  render(FilePanel, { schema: schemaOf(), doc: stored, mode: "edit", readOnly: true, ...edit });
  expect(offered()).toBe(false);
});

test("Edit image opens the dialog; a save closes it and says so", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  const onedit = vi.fn(async () => true);
  render(FilePanel, { schema: schemaOf(), doc: { ...stored, focalX: 50, focalY: 50 }, mode: "edit", readOnly: false, onreplace: vi.fn(), onedit });
  await fireEvent.click(screen.getByRole("button", { name: "Edit image" }));
  const dialog = screen.getByRole("dialog", { name: "Edit image" });
  await fireEvent.keyDown(screen.getByRole("slider", { name: "Focal point" }), { key: "ArrowRight" });
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(onedit).toHaveBeenCalledWith({ focalPoint: { x: 51, y: 50 } }, expect.anything());
  expect((await screen.findByRole("status")).textContent).toContain("Image saved.");
  expect(dialog.isConnected).toBe(false);
});
