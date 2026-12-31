// @vitest-environment jsdom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { createDraft, type Draft } from "../draft.svelte.ts";
import roundtrip from "../fixtures/roundtrip.json";
import SettingsTab from "./SettingsTab.svelte";

vi.mock("../changes.ts", async (real) => ({
  ...(await real<object>()),
  uploadLimits: () =>
    Promise.resolve({
      storages: [
        { name: "default", local: true },
        { name: "s3", local: false },
      ],
      maxFileSize: 50 * 1024 * 1024,
      maxPixels: 100_000_000,
    }),
}));

beforeAll(() => {
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
    this.open = false;
  };
});
afterEach(cleanup);

const entryOf = (schema: Schema): SchemaEntry => ({
  id: schema.slug,
  schemaVersion: 3,
  schema,
  builtin: false,
  dataOnly: [],
});
let view: ReturnType<typeof render<typeof SettingsTab>>;
async function open(
  schema: Schema,
  world: Schema[] = [],
  focusOn: string | null = null,
): Promise<Draft> {
  const entries = [schema, ...world.filter((w) => w.slug !== schema.slug)].map(
    entryOf,
  );
  const draft = createDraft(entries[0]);
  view = render(SettingsTab, {
    onentry: vi.fn(),
    draft,
    world: entries,
    focusOn,
  });
  // The server's limits arrive.
  await new Promise((r) => setTimeout(r));
  await tick();
  return draft;
}
const media = (upload: unknown = true): Schema =>
  ({
    slug: "media",
    kind: "collection",
    upload,
    fields: [{ name: "alt", type: "text" }],
  }) as Schema;
const files = () => within(screen.getByRole("group", { name: "Files" }));
const upload = (d: Draft) => d.compact().upload as Record<string, unknown>;

test("turning files on asks first, and writes upload", async () => {
  const draft = await open({
    slug: "media",
    kind: "collection",
    fields: [],
  } as Schema);
  await fireEvent.click(files().getByRole("checkbox", { name: "Hold files" }));
  expect(draft.compact().upload).toBeUndefined();
  const ask = screen.getByRole("dialog", { name: "Hold files?" });
  expect(ask.textContent).toContain(
    "Each media gets a file upload, and the media library shows it.",
  );
  await fireEvent.click(
    within(ask).getByRole("button", { name: "Hold files" }),
  );
  expect(draft.compact().upload).toBe(true);
  expect(files().getByRole("checkbox", { name: "Hold files" })).toHaveProperty(
    "checked",
    true,
  );
});

test("storage offers only S13's names", async () => {
  const draft = await open(media());
  const storage = files().getByRole("combobox", { name: "Storage" });
  expect(
    within(storage)
      .getAllByRole("option")
      .map((o) => o.textContent),
  ).toEqual(["default", "s3"]);
  // A local storage keeps files locally: that can't be switched off.
  expect(
    files().getByRole("checkbox", { name: "Store files in local storage" }),
  ).toHaveProperty("disabled", true);
  await fireEvent.change(storage, { target: { value: "s3" } });
  expect(upload(draft).storage).toBe("s3");
  const local = files().getByRole("checkbox", {
    name: "Store files in local storage",
  });
  expect(local).toHaveProperty("disabled", false);
  await fireEvent.click(local);
  expect(upload(draft).disableLocalStorage).toBe(true);
});

test("largest file can't pass the server's limit", async () => {
  const draft = await open(media());
  const largest = files().getByRole("textbox", { name: "Largest file (MB)" });
  await fireEvent.input(largest, { target: { value: "60" } });
  expect(draft.compact().upload).toBe(true);
  expect(files().getByText("Up to 50 MB, this server's limit")).toBeTruthy();
  await fireEvent.input(largest, { target: { value: "10" } });
  expect(upload(draft).filesizeLimit).toBe(10 * 1024 * 1024);
  expect(files().queryByText("Up to 50 MB, this server's limit")).toBeNull();
  // Empty again: the server's limit, and the draft as it was.
  await fireEvent.input(largest, { target: { value: "" } });
  expect(draft.compact().upload).toBe(true);
  expect(draft.dirty).toBe(false);
  // The decode limit too.
  const decode = files().getByRole("textbox", {
    name: "Decode limit (pixels)",
  });
  await fireEvent.input(decode, { target: { value: "200000000" } });
  expect(draft.compact().upload).toBe(true);
  expect(
    files().getByText("Up to 100,000,000 pixels, this server's limit"),
  ).toBeTruthy();
  await fireEvent.input(decode, { target: { value: "5000" } });
  expect(upload(draft).constructorOptions).toEqual({ limitInputPixels: 5000 });
});

test("the three guard options are read-only when set and absent otherwise", async () => {
  await open(
    media({
      skipSafeFetch: false,
      allowRestrictedFileTypes: false,
      modifyResponseHeaders: {},
    }),
  );
  expect(files().queryByText(/schema file/)).toBeNull();
  cleanup();
  const draft = await open(
    media({
      skipSafeFetch: true,
      allowRestrictedFileTypes: true,
      modifyResponseHeaders: { "X-Frame-Options": "DENY" },
    }),
  );
  const line = files().getByText(/schema file/);
  expect(line.textContent).toContain("skipSafeFetch");
  expect(line.textContent).toContain("allowRestrictedFileTypes");
  expect(line.textContent).toContain("modifyResponseHeaders");
  // Never a control.
  for (const name of [/safe ?fetch/i, /restricted/i, /header/i])
    expect(files().queryByRole("checkbox", { name })).toBeNull();
  expect(files().queryAllByRole("textbox", { name: /header/i })).toEqual([]);
  expect(draft.dirty).toBe(false);
});

test("turning files off names the upload fields that point here", async () => {
  const pages = {
    slug: "pages",
    kind: "collection",
    labels: { plural: "Pages", singular: "Page" },
    fields: [{ name: "hero", type: "upload", relationTo: "media" }],
  } as Schema;
  const draft = await open(media(), [pages]);
  const hold = files().getByRole("checkbox", { name: "Hold files" });
  await fireEvent.click(hold);
  expect(draft.compact().upload).toBe(true);
  expect(hold).toHaveProperty("checked", true);
  const link = files().getByRole("link", { name: "Pages › Hero" });
  expect(link.getAttribute("href")).toContain("pages");
  // With nothing pointing here, it goes.
  cleanup();
  const alone = await open(media());
  await fireEvent.click(files().getByRole("checkbox", { name: "Hold files" }));
  expect(alone.compact().upload).toBeUndefined();
});

test("each option writes its key and putting it back leaves the draft clean", async () => {
  const draft = await open(media(), roundtrip as unknown as Schema[]);
  const flip = async (name: string, key: string, on: unknown) => {
    await fireEvent.click(files().getByRole("checkbox", { name }));
    expect(upload(draft)[key], key).toEqual(on);
    await fireEvent.click(files().getByRole("checkbox", { name }));
    expect(draft.dirty, key).toBe(false);
  };
  await flip("Images", "mimeTypes", ["image/*"]);
  await flip("Let writers crop images", "crop", false);
  await flip("Let writers set a focal point", "focalPoint", false);
  await flip("Trim plain borders", "trimOptions", {});
  await flip("Keep image metadata", "withMetadata", true);
  await flip(
    "Writers must add a file when creating",
    "filesRequiredOnCreate",
    false,
  );
  await flip("Bulk upload", "bulkUpload", true);
  await flip("Show a preview", "displayPreview", true);
  await flip("Hide the file input on create", "hideFileInputOnCreate", true);
  await flip("Hide “Replace file”", "hideRemoveFile", true);
  await flip("Cache tags", "cacheTags", true);
  await flip("Alt", "filenameCompoundIndex", ["alt"]);

  const set = async (
    name: string,
    value: string,
    key: string,
    want: unknown,
  ) => {
    await fireEvent.input(files().getByRole("textbox", { name }), {
      target: { value },
    });
    expect(upload(draft)[key], key).toEqual(want);
    await fireEvent.input(files().getByRole("textbox", { name }), {
      target: { value: "" },
    });
    expect(draft.dirty, key).toBe(false);
  };
  await set("Other types", "text/csv, text/plain", "mimeTypes", [
    "text/csv",
    "text/plain",
  ]);
  await set("Folder in storage", "uploads/media", "staticDir", "uploads/media");
  const resize = within(
    files().getByRole("group", { name: "Resize the original" }),
  );
  await fireEvent.input(resize.getByRole("textbox", { name: "Width" }), {
    target: { value: "2000" },
  });
  expect(upload(draft).resizeOptions).toEqual({ width: 2000 });
  await fireEvent.input(resize.getByRole("textbox", { name: "Width" }), {
    target: { value: "" },
  });
  expect(draft.dirty).toBe(false);

  const pick = (name: string, value: string) =>
    fireEvent.change(files().getByRole("combobox", { name }), {
      target: { value },
    });
  await pick("Output format", "webp");
  expect(upload(draft).formatOptions).toEqual({ format: "webp" });
  await fireEvent.input(files().getByRole("textbox", { name: "Quality" }), {
    target: { value: "70" },
  });
  expect(upload(draft).formatOptions).toEqual({
    format: "webp",
    options: { quality: 70 },
  });
  await pick("Output format", "");
  expect(draft.dirty).toBe(false);

  await pick("Add from a URL", "list");
  await fireEvent.input(files().getByRole("textbox", { name: "Hosts" }), {
    target: { value: "example.com, cdn.example.com" },
  });
  expect(upload(draft).pasteURL).toEqual({
    allowList: [{ hostname: "example.com" }, { hostname: "cdn.example.com" }],
  });
  await pick("Add from a URL", "off");
  expect(upload(draft).pasteURL).toBe(false);
  await pick("Add from a URL", "on");
  expect(draft.dirty).toBe(false);

  // Image sizes: added, named, picked as the thumbnail, removed.
  await fireEvent.click(
    files().getByRole("button", { name: "Add image size" }),
  );
  const size = within(files().getByRole("group", { name: "Size 1" }));
  expect(size.getByRole("textbox", { name: "Name" })).toBe(
    document.activeElement,
  );
  await fireEvent.input(size.getByRole("textbox", { name: "Name" }), {
    target: { value: "thumb" },
  });
  await fireEvent.input(size.getByRole("textbox", { name: "Width" }), {
    target: { value: "320" },
  });
  await fireEvent.change(size.getByRole("combobox", { name: "Fit" }), {
    target: { value: "contain" },
  });
  await fireEvent.click(size.getByRole("checkbox", { name: "Don't enlarge" }));
  expect(upload(draft).imageSizes).toEqual([
    { name: "thumb", width: 320, fit: "contain", withoutEnlargement: true },
  ]);
  await pick("Thumbnail size", "thumb");
  expect(upload(draft).adminThumbnail).toBe("thumb");
  await pick("Thumbnail size", "");
  await fireEvent.click(files().getByRole("button", { name: "Remove size 1" }));
  expect(draft.dirty).toBe(false);
});

test("a full stored upload mounts clean and edits in place", async () => {
  const world = roundtrip as unknown as Schema[];
  const stored = world.find((s) => s.slug === "media")!;
  const draft = await open(stored, world);
  expect(draft.dirty).toBe(false);
  expect(
    files().getByRole("textbox", { name: "Largest file (MB)" }),
  ).toHaveProperty("value", "10");
  await fireEvent.click(files().getByRole("checkbox", { name: "Bulk upload" }));
  await fireEvent.click(files().getByRole("checkbox", { name: "Bulk upload" }));
  expect(draft.dirty).toBe(false);
});

// Fix round 1.
const box = (name: string) => files().getByRole("checkbox", { name });
const roundtripMedia = () =>
  (roundtrip as unknown as Schema[]).find((s) => s.slug === "media")!;

test("Trim turns on in an object upload, and back on keeps the stored threshold", async () => {
  const draft = await open(media({ bulkUpload: true }));
  await fireEvent.click(box("Trim plain borders"));
  expect(upload(draft).trimOptions).toEqual({});
  expect(box("Trim plain borders")).toHaveProperty("checked", true);
  cleanup();
  const stored = await open(roundtripMedia(), roundtrip as unknown as Schema[]);
  await fireEvent.click(box("Trim plain borders"));
  expect(upload(stored).trimOptions ?? null).toBeNull();
  await fireEvent.click(box("Trim plain borders"));
  expect(upload(stored).trimOptions).toEqual({
    threshold: 10,
    background: null,
  });
  expect(stored.dirty).toBe(false);
});

test("Any takes every type, and clears the list", async () => {
  const draft = await open(media({ mimeTypes: ["image/*", "text/csv"] }));
  expect(box("Any")).toHaveProperty("checked", false);
  await fireEvent.click(box("Any"));
  expect(draft.compact().upload).toEqual({});
  expect(box("Any")).toHaveProperty("checked", true);
  expect(box("Images")).toHaveProperty("checked", false);
});

test("a local storage puts local storage back on", async () => {
  const draft = await open(media());
  const storage = files().getByRole("combobox", { name: "Storage" });
  await fireEvent.change(storage, { target: { value: "s3" } });
  await fireEvent.click(box("Store files in local storage"));
  expect(upload(draft).disableLocalStorage).toBe(true);
  await fireEvent.change(storage, { target: { value: "default" } });
  expect(draft.compact().upload).toBe(true);
  expect(box("Store files in local storage")).toHaveProperty("checked", true);
  expect(box("Store files in local storage")).toHaveProperty("disabled", true);
});

test("an image size's error marks its input, and the summary's path focuses it", async () => {
  await open(
    media({ imageSizes: [{ name: "Bad Name", width: 10 }] }),
    [],
    "upload.imageSizes.0.name",
  );
  const name = within(files().getByRole("group", { name: "Size 1" })).getByRole(
    "textbox",
    { name: "Name" },
  );
  expect(name.getAttribute("aria-invalid")).toBe("true");
  expect(
    document.getElementById(name.getAttribute("aria-describedby")!)
      ?.textContent,
  ).toMatch(/\S/);
  expect(document.activeElement).toBe(name);
});

test("each upload control a server refusal names takes focus by its path", async () => {
  const cases: [string, () => HTMLElement][] = [
    [
      "upload.storage",
      () => files().getByRole("combobox", { name: "Storage" }),
    ],
    [
      "upload.staticDir",
      () => files().getByRole("textbox", { name: "Folder in storage" }),
    ],
    [
      "upload.pasteURL.allowList.0.hostname",
      () => files().getByRole("textbox", { name: "Hosts" }),
    ],
    [
      "upload.mimeTypes.0",
      () => files().getByRole("group", { name: "Allowed types" }),
    ],
    [
      "upload.imageSizes.0.width",
      () =>
        within(files().getByRole("group", { name: "Size 1" })).getByRole(
          "textbox",
          { name: "Width" },
        ),
    ],
    [
      "upload.imageSizes.0",
      () => files().getByRole("group", { name: "Size 1" }),
    ],
    [
      "upload.filesizeLimit",
      () => files().getByRole("textbox", { name: "Largest file (MB)" }),
    ],
    [
      "upload.constructorOptions.limitInputPixels",
      () => files().getByRole("textbox", { name: "Decode limit (pixels)" }),
    ],
    [
      "upload.formatOptions.format",
      () => files().getByRole("combobox", { name: "Output format" }),
    ],
    [
      "upload.formatOptions.options.quality",
      () => outer().getByRole("textbox", { name: "Quality" }),
    ],
    [
      "upload.resizeOptions.width",
      () =>
        within(
          files().getByRole("group", { name: "Resize the original" }),
        ).getByRole("textbox", { name: "Width" }),
    ],
    [
      "upload.resizeOptions.fit",
      () => files().getByRole("group", { name: "Resize the original" }),
    ],
    ["upload.crop", () => box("Let writers crop images")],
    ["upload.focalPoint", () => box("Let writers set a focal point")],
    ["upload.trimOptions.threshold", () => box("Trim plain borders")],
    ["upload.cacheTags", () => box("Cache tags")],
    [
      "upload.imageSizes.0.formatOptions.options.quality",
      () =>
        within(files().getByRole("group", { name: "Size 1" })).getByRole(
          "textbox",
          { name: "Quality" },
        ),
    ],
    [
      "upload.imageSizes.0.position",
      () =>
        within(files().getByRole("group", { name: "Size 1" })).getByRole(
          "combobox",
          { name: "Crop position" },
        ),
    ],
  ];
  // The original's quality, not a size's.
  const outer = () =>
    within(files().getByText("Output format").closest("div")!);
  for (const [path, el] of cases) {
    await open(
      media({
        pasteURL: { allowList: [{ hostname: "a.example" }] },
        imageSizes: [
          { name: "a", width: 1, formatOptions: { format: "webp" } },
        ],
        formatOptions: { format: "png" },
      }),
      [],
      path,
    );
    expect(document.activeElement, path).toBe(el());
    cleanup();
  }
});

test("the thumbnail and the held box are marked when in error", async () => {
  await open(media({ adminThumbnail: "nope" }));
  expect(
    files()
      .getByRole("combobox", { name: "Thumbnail size" })
      .getAttribute("aria-invalid"),
  ).toBe("true");
  cleanup();
  const pages = {
    slug: "pages",
    kind: "collection",
    fields: [{ name: "hero", type: "upload", relationTo: "media" }],
  } as Schema;
  await open(media(), [pages]);
  await fireEvent.click(box("Hold files"));
  expect(box("Hold files").getAttribute("aria-invalid")).toBe("true");
});

test("largest file keeps what's typed, and a small stored limit isn't 0", async () => {
  const draft = await open(media());
  const largest = files().getByRole("textbox", { name: "Largest file (MB)" });
  for (const v of ["1", "1.", "1.2", "1.25"])
    await fireEvent.input(largest, { target: { value: v } });
  await tick();
  expect(largest).toHaveProperty("value", "1.25");
  expect(upload(draft).filesizeLimit).toBe(Math.round(1.25 * 1024 * 1024));
  cleanup();
  await open(media({ filesizeLimit: 1000 }));
  expect(
    Number(
      (
        files().getByRole("textbox", {
          name: "Largest file (MB)",
        }) as HTMLInputElement
      ).value,
    ),
  ).toBeGreaterThan(0);
});

test("stored false and null come back when put back", async () => {
  const draft = await open(roundtripMedia(), roundtrip as unknown as Schema[]);
  await fireEvent.click(box("Cache tags"));
  expect(upload(draft).cacheTags).toBe(true);
  await fireEvent.click(box("Cache tags"));
  expect(draft.dirty).toBe(false);
  const wide = within(files().getByRole("group", { name: "Size 2" }));
  await fireEvent.click(wide.getByRole("checkbox", { name: "Don't enlarge" }));
  await fireEvent.click(wide.getByRole("checkbox", { name: "Don't enlarge" }));
  expect(draft.dirty).toBe(false);
});

test("every flag writes into an object upload and back", async () => {
  const draft = await open(media({ storage: "default" }));
  for (const [name, key, want] of [
    ["Let writers crop images", "crop", false],
    ["Let writers set a focal point", "focalPoint", false],
    ["Keep image metadata", "withMetadata", true],
    ["Writers must add a file when creating", "filesRequiredOnCreate", false],
    ["Bulk upload", "bulkUpload", true],
    ["Show a preview", "displayPreview", true],
    ["Hide the file input on create", "hideFileInputOnCreate", true],
    ["Hide “Replace file”", "hideRemoveFile", true],
    ["Cache tags", "cacheTags", true],
  ] as const) {
    await fireEvent.click(box(name));
    expect(upload(draft)[key], key).toBe(want);
    await fireEvent.click(box(name));
    expect(draft.dirty, key).toBe(false);
  }
});

test("a rich text upload node pointing here keeps files on", async () => {
  const posts = {
    slug: "posts",
    kind: "collection",
    labels: { plural: "Posts", singular: "Post" },
    fields: [
      {
        name: "body",
        type: "richText",
        relationTo: ["media"],
        upload: { collections: { media: { fields: [] } } },
      },
    ],
  } as Schema;
  const draft = await open(media(), [posts]);
  await fireEvent.click(box("Hold files"));
  expect(draft.compact().upload).toBe(true);
  expect(files().getByRole("link", { name: "Posts › Body" })).toBeTruthy();
});

test("a stored storage the server doesn't list stays on offer", async () => {
  await open(media({ storage: "old" }));
  const storage = files().getByRole("combobox", { name: "Storage" });
  expect(
    within(storage)
      .getAllByRole("option")
      .map((o) => o.textContent),
  ).toEqual(["old", "default", "s3"]);
  expect(storage).toHaveProperty("value", "old");
});

test("turning files back on brings back what was set before turning off", async () => {
  const draft = await open(media());
  await fireEvent.click(box("Cache tags"));
  await fireEvent.click(box("Hold files"));
  expect(draft.compact().upload).toBeUndefined();
  await fireEvent.click(box("Hold files"));
  await fireEvent.click(
    within(screen.getByRole("dialog", { name: "Hold files?" })).getByRole(
      "button",
      { name: "Hold files" },
    ),
  );
  expect(upload(draft).cacheTags).toBe(true);
});

test("unique file names offer the built-ins the server takes", async () => {
  const draft = await open(media());
  await fireEvent.click(
    within(
      files().getByRole("group", { name: "Unique file names per" }),
    ).getByRole("checkbox", { name: "Filename" }),
  );
  expect(upload(draft).filenameCompoundIndex).toEqual(["filename"]);
});

test("the refusal goes once nothing points here", async () => {
  const pages = {
    slug: "pages",
    kind: "collection",
    fields: [{ name: "hero", type: "upload", relationTo: "media" }],
  } as Schema;
  const draft = await open(media(), [pages]);
  await fireEvent.click(box("Hold files"));
  expect(box("Hold files").getAttribute("aria-describedby")).toBeTruthy();
  await view.rerender({ draft, world: [entryOf(draft.schema)] });
  expect(box("Hold files").getAttribute("aria-describedby")).toBeNull();
  expect(files().queryByText(/Files stay on/)).toBeNull();
});

test("removing a size leaves the next one its own stored form", async () => {
  const draft = await open(roundtripMedia(), roundtrip as unknown as Schema[]);
  await fireEvent.click(files().getByRole("button", { name: "Remove size 1" }));
  const wide = within(files().getByRole("group", { name: "Size 1" }));
  await fireEvent.click(wide.getByRole("checkbox", { name: "Don't enlarge" }));
  await fireEvent.click(wide.getByRole("checkbox", { name: "Don't enlarge" }));
  const sizes = upload(draft).imageSizes as Record<string, unknown>[];
  expect(sizes[0].name).toBe("wide");
  expect(
    "withoutEnlargement" in sizes[0] && sizes[0].withoutEnlargement === null,
  ).toBe(true);
});

// Fix round 2.
test("numbers the server refuses are marked and not written", async () => {
  const draft = await open(
    media({
      imageSizes: [{ name: "a", width: 1, formatOptions: { format: "webp" } }],
      formatOptions: { format: "png" },
    }),
  );
  const before = JSON.stringify(draft.compact());
  const size = within(files().getByRole("group", { name: "Size 1" }));
  const cases: [HTMLElement, string][] = [
    [files().getByRole("textbox", { name: "Largest file (MB)" }), "-1"],
    [
      files()
        .getByText("Output format")
        .closest("div")!
        .querySelector("input")!,
      "0",
    ],
    [
      files()
        .getByText("Output format")
        .closest("div")!
        .querySelector("input")!,
      "300",
    ],
    [size.getByRole("textbox", { name: "Quality" }), "101"],
    [files().getByRole("textbox", { name: "Decode limit (pixels)" }), "0"],
    [
      within(
        files().getByRole("group", { name: "Resize the original" }),
      ).getByRole("textbox", { name: "Width" }),
      "0",
    ],
  ];
  for (const [input, value] of cases) {
    await fireEvent.input(input, { target: { value } });
    expect(input.getAttribute("aria-invalid"), value).toBe("true");
    expect(
      document.getElementById(input.getAttribute("aria-describedby")!)
        ?.textContent,
      value,
    ).toMatch(/\S/);
    expect(JSON.stringify(draft.compact()), value).toBe(before);
  }
  // In range again: written, and no longer marked.
  const quality = size.getByRole("textbox", { name: "Quality" });
  await fireEvent.input(quality, { target: { value: "80" } });
  expect(quality.getAttribute("aria-invalid")).toBeNull();
  expect(
    (upload(draft).imageSizes as Record<string, unknown>[])[0].formatOptions,
  ).toEqual({ format: "webp", options: { quality: 80 } });
});

test("a size renamed and back keeps its stored form", async () => {
  const draft = await open(
    media({ imageSizes: [{ name: "a", width: 1, withoutEnlargement: null }] }),
  );
  const size = within(files().getByRole("group", { name: "Size 1" }));
  await fireEvent.input(size.getByRole("textbox", { name: "Name" }), {
    target: { value: "b" },
  });
  await fireEvent.click(size.getByRole("checkbox", { name: "Don't enlarge" }));
  await fireEvent.click(size.getByRole("checkbox", { name: "Don't enlarge" }));
  await fireEvent.input(size.getByRole("textbox", { name: "Name" }), {
    target: { value: "a" },
  });
  expect(draft.dirty).toBe(false);
});
