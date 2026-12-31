import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, tab, test, uniqueTitle } from "./fixtures.ts";
import { PNG, stored as uploaded } from "./media.ts";

// Stories (schema.json): `body` takes every feature, links to articles and the library, holds
// library files with a caption and Note blocks; `plain` allows only bold and italic;
// `sections` is a blocks field whose Prose rows hold rich text. They autosave after 2 s.
const INTERVAL = 2000;
type Node = { type: string; attrs?: Record<string, unknown>; content?: Node[]; text?: string; marks?: Node[] };
const p = (text: string, marks?: Node[]): Node => ({ type: "paragraph", content: [{ type: "text", text, ...(marks && { marks }) }] });
const doc = (...content: Node[]): Node => ({ type: "doc", content });

async function newStory(api: APIRequestContext, data: Record<string, unknown> = {}) {
  const title = uniqueTitle("Story");
  const res = await api.post("/api/stories", { data: { title, ...data } });
  expect(res.status(), await res.text()).toBe(201);
  const { id } = (await res.json()) as { id: string };
  return { id, title, href: `/admin/collections/stories/${id}/` };
}

const read = async (api: APIRequestContext, id: string) =>
  (await (await api.get(`/api/stories/${id}?draft=true&depth=0`)).json()) as Record<string, unknown>;

/** Waits for the stored `name` to be `want`: an autosave lands it. */
const storedAs = (api: APIRequestContext, id: string, name: string, want: unknown) =>
  expect.poll(async () => (await read(api, id))[name], { timeout: 3 * INTERVAL + 5000 }).toEqual(want);

/** Every write to stories the page makes, not counting the lock's take and renews. */
function writes(page: Page) {
  const seen: string[] = [];
  page.on("request", (r) => {
    const url = new URL(r.url());
    if (["PATCH", "POST", "PUT"].includes(r.method()) && url.pathname.startsWith("/api/stories") && !url.pathname.endsWith("/lock")) seen.push(`${r.method()} ${url.pathname}${url.search}`);
  });
  return seen;
}

const editorOf = (page: Page, name: string) => page.getByRole("textbox", { name, exact: true });
const toolbarOf = (page: Page, name: string) => page.getByRole("toolbar", { name: `${name} formatting` });

/** Types `text` into a search box as someone would, once the dialog it's in has settled. */
async function search(box: Locator, text: string) {
  await box.click();
  await box.pressSequentially(text);
}

/** Pastes `data` into `target` as the browser would: a paste event carrying a DataTransfer. */
async function paste(target: Locator, data: { html?: string; file?: { name: string; type: string; base64: string } }) {
  await target.evaluate((el, d) => {
    const dt = new DataTransfer();
    if (d.html) dt.setData("text/html", d.html);
    if (d.file) {
      const bytes = Uint8Array.from(atob(d.file.base64), (c) => c.charCodeAt(0));
      dt.items.add(new File([bytes], d.file.name, { type: d.file.type }));
    }
    // Firefox drops a constructed ClipboardEvent's clipboardData; ProseMirror only reads the property.
    const event = new Event("paste", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: dt });
    el.dispatchEvent(event);
  }, data);
}

/** Cuts or copies what's selected in `from` as the browser would, then pastes it into `to`: the
 * cut or copy event fills a DataTransfer through the editor's own handler, and the paste event
 * carries that DataTransfer, so nothing is put together by hand. */
async function clip(page: Page, kind: "cut" | "copy", from: Locator, to: Locator, beforePaste: () => Promise<void> = async () => {}) {
  const data = await page.evaluateHandle(() => new DataTransfer());
  const fire = (el: Element, [type, dt]: readonly [string, DataTransfer]) => {
    // Firefox drops a constructed ClipboardEvent's clipboardData; ProseMirror only reads the property.
    const event = new Event(type, { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: dt });
    el.dispatchEvent(event);
  };
  await from.evaluate(fire, [kind, data] as const);
  expect(await data.evaluate((dt) => dt.getData("text/html"))).not.toBe("");
  await beforePaste();
  await to.evaluate(fire, ["paste", data] as const);
}

/** Copies what's selected in `from` and drops it on the middle of `to`, as a drag from another
 * editor arrives: a drop event carrying the copy's DataTransfer, at a point in `to`. */
async function dropCopy(page: Page, from: Locator, to: Locator) {
  const data = await page.evaluateHandle(() => new DataTransfer());
  await from.evaluate((el, dt) => {
    const event = new Event("copy", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "clipboardData", { value: dt });
    el.dispatchEvent(event);
  }, data);
  await to.evaluate((el, dt) => {
    const r = el.getBoundingClientRect();
    const event = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperties(event, { dataTransfer: { value: dt }, clientX: { value: r.left + r.width / 2 }, clientY: { value: r.top + r.height / 2 } });
    el.dispatchEvent(event);
  }, data);
}

// macOS moves by line and document with Command and the arrows; Home and End scroll there.
const mac = process.platform === "darwin";
const KEY = mac
  ? { home: "Meta+ArrowLeft", end: "Meta+ArrowRight", selectHome: "Shift+Meta+ArrowLeft" }
  : { home: "Home", end: "End", selectHome: "Shift+Home" };

/** Selects the text of the line the caret is on. */
async function selectLine(page: Page) {
  await page.keyboard.press(KEY.end);
  await page.keyboard.press(KEY.selectHome);
}

test.describe("rich text", { tag: "@cross" }, () => {
  // Several autosave intervals each, and uploads.
  test.describe.configure({ timeout: 90_000 });

  test("every toolbar feature saves the expected JSON", async ({ page, admin }) => {
    const story = await newStory(admin);
    await signIn(page, "editor");
    await page.goto(story.href);
    const body = editorOf(page, "Body");
    const bar = toolbarOf(page, "Body");
    await body.click();
    const marks = ["Bold", "Italic", "Underline", "Strikethrough", "Code", "Subscript", "Superscript"];
    const blocks = ["Heading 2", "Bullet list", "Numbered list", "Task list", "Quote", "Code block"];
    const lines = [...marks, ...blocks, "link"];
    await page.keyboard.type(lines.join("\n"));
    // Each line is picked with the mouse, as someone would; a mark's line is one word.
    const line = (text: string) => body.getByText(text, { exact: true });
    for (const name of marks) {
      await line(name).dblclick();
      await bar.getByRole("button", { name, exact: true }).click();
      await expect(bar.getByRole("button", { name, exact: true })).toHaveAttribute("aria-pressed", "true");
    }
    for (const name of blocks) {
      await line(name).click();
      if (name.startsWith("Heading")) await bar.getByRole("combobox", { name: "Text style" }).selectOption({ label: name });
      else await bar.getByRole("button", { name, exact: true }).click();
    }
    await line("link").dblclick();
    await bar.getByRole("button", { name: "Link", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Link" });
    await dialog.getByRole("textbox", { name: "Web address" }).fill("https://example.com/");
    await dialog.getByRole("checkbox", { name: "Open in a new tab" }).check();
    await dialog.getByRole("button", { name: "Add link" }).click();
    await line("link").click();
    await page.keyboard.press(KEY.end);
    await bar.getByRole("button", { name: "Horizontal line", exact: true }).click();
    await bar.getByRole("button", { name: "Table", exact: true }).click();
    await expectAccessible(page);

    const mark = (type: string, text: string) => p(text, [{ type }]);
    const cell = (type: string) => ({ type, content: [{ type: "paragraph" }] });
    const row = (type: string) => ({ type: "tableRow", content: [cell(type), cell(type), cell(type)] });
    await storedAs(
      admin,
      story.id,
      "body",
      doc(
        mark("bold", "Bold"),
        mark("italic", "Italic"),
        mark("underline", "Underline"),
        mark("strike", "Strikethrough"),
        mark("code", "Code"),
        mark("subscript", "Subscript"),
        mark("superscript", "Superscript"),
        { type: "heading", attrs: { level: 2 }, content: [{ type: "text", text: "Heading 2" }] },
        { type: "bulletList", content: [{ type: "listItem", content: [p("Bullet list")] }] },
        { type: "orderedList", content: [{ type: "listItem", content: [p("Numbered list")] }] },
        { type: "taskList", content: [{ type: "taskItem", content: [p("Task list")] }] },
        { type: "blockquote", content: [p("Quote")] },
        { type: "codeBlock", content: [{ type: "text", text: "Code block" }] },
        p("link", [{ type: "link", attrs: { href: "https://example.com/", newTab: true } }]),
        { type: "horizontalRule" },
        { type: "table", content: [row("tableHeader"), row("tableCell"), row("tableCell")] },
      ),
    );
  });

  test("a table grows and shrinks from the Table menu, and saves as the server takes it", async ({ page, admin }) => {
    const story = await newStory(admin);
    await signIn(page, "editor");
    await page.goto(story.href);
    const body = editorOf(page, "Body");
    const bar = toolbarOf(page, "Body");
    await body.click();
    await bar.getByRole("button", { name: "Table", exact: true }).click();
    await page.keyboard.type("Head");
    const menu = bar.getByRole("button", { name: "Table", exact: true });
    await expect(menu).toHaveAttribute("aria-expanded", "false");
    const pick = async (name: string) => {
      await menu.click();
      await bar.getByRole("button", { name, exact: true }).click();
    };
    await pick("Add row below");
    await pick("Add column right");
    await pick("Add column left");
    await pick("Delete column");
    const shape = async () => {
      const text = (await read(admin, story.id)).body as Node;
      const table = text?.content?.find((n) => n.type === "table");
      return table && table.content!.map((row) => row.content!.length);
    };
    await expect.poll(shape, { timeout: 3 * INTERVAL + 5000 }).toEqual([4, 4, 4, 4]);
    await pick("Delete table");
    await expect.poll(shape, { timeout: 3 * INTERVAL + 5000 }).toBeUndefined();
    await expect(bar.getByRole("button", { name: "Table", exact: true })).not.toHaveAttribute("aria-expanded");
  });

  test("internal link, relationship, upload and block nodes", async ({ page, admin }) => {
    const target = await admin.post("/api/articles", { data: { title: uniqueTitle("Target") } });
    const article = (await target.json()) as { id: string; title: string };
    const file = await uploaded(admin, "library", `${uniqueTitle("pic").replace(/\W+/g, "-")}.png`);
    const story = await newStory(admin, { body: doc(p("see this")) });
    await signIn(page, "editor");
    await page.goto(story.href);
    const body = editorOf(page, "Body");
    const bar = toolbarOf(page, "Body");
    await body.click();
    await selectLine(page);

    // A link to a document, chosen by title and stored by id.
    await bar.getByRole("button", { name: "Link", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Link" });
    await dialog.getByRole("tab", { name: "Link to a document" }).click();
    await expect(dialog.getByRole("tab", { name: "Link to a document" })).toHaveAttribute("aria-selected", "true");
    await search(dialog.getByRole("combobox", { name: "Document" }), article.title.slice(0, 12));
    await dialog.getByRole("option", { name: article.title }).click();
    await expectAccessible(page);
    await dialog.getByRole("button", { name: "Add link" }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);

    // A linked document, a file and a block, each from Insert.
    await body.getByText("see this").click();
    await page.keyboard.press(KEY.end);
    await bar.getByRole("button", { name: "Insert", exact: true }).click();
    await bar.getByRole("button", { name: "Linked document" }).click();
    const pick = page.getByRole("dialog", { name: "Linked document" });
    await search(pick.getByRole("combobox", { name: "Document" }), article.title.slice(0, 12));
    await pick.getByRole("option", { name: article.title }).click();
    await pick.getByRole("button", { name: "Insert" }).click();
    await expect(body.getByRole("link", { name: article.title })).toBeVisible();

    await bar.getByRole("button", { name: "Insert", exact: true }).click();
    await bar.getByRole("button", { name: "File from Library" }).click();
    const library = page.getByRole("dialog", { name: "Choose from library" });
    await library.getByRole("button", { name: new RegExp(file.filename) }).click();
    // The node's view mounts after the pick lands: typing before then goes to the text below.
    const caption = body.getByRole("textbox", { name: "Caption" });
    await expect(caption).toBeVisible();
    await caption.click();
    await caption.fill("A caption");
    await expect(caption).toHaveValue("A caption");

    await bar.getByRole("button", { name: "Insert", exact: true }).click();
    await bar.getByRole("button", { name: "Note" }).click();
    const label = body.getByRole("textbox", { name: "Label" });
    await expect(label).toBeVisible();
    await label.click();
    await label.fill("Hi");
    await expectAccessible(page);

    const linked = { type: "link", attrs: { doc: { relationTo: "articles", value: article.id } } };
    const want = doc(
      p("see this", [linked]),
      { type: "relationship", attrs: { relationTo: "articles", value: article.id } },
      { type: "upload", attrs: { relationTo: "library", value: file.id, fields: { caption: "A caption" } } },
      // Seeded with its default, which an update may write.
      { type: "block", attrs: { blockType: "note", fields: { label: "Hi", tone: "calm" } } },
    );
    await expect
      .poll(async () => {
        const got = structuredClone((await read(admin, story.id)).body) as Node;
        // The server gives the block its id; the trailing paragraph is the editor's.
        for (const n of got?.content ?? []) if (n.type === "block") delete n.attrs?.id;
        if (got?.content?.at(-1)?.type === "paragraph" && !got.content.at(-1)!.content) got.content.pop();
        return got;
      }, { timeout: 3 * INTERVAL + 5000 })
      .toEqual(want);

    // A server error on a node's field shows on that field, in the node.
    await label.fill("Far too long");
    await page.getByRole("group", { name: "Publish", exact: true }).getByRole("button", { name: "Save draft" }).click();
    await expect(label).toHaveAttribute("aria-invalid", "true");

    // Reached from the text with Tab, and removed by keyboard, by name.
    await body.getByText("see this").click();
    const remove = body.getByRole("button", { name: "Remove Note" });
    for (let i = 0; i < 30 && !(await remove.evaluate((el) => el === document.activeElement)); i++) await tab(page);
    await expect(remove).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(body.getByRole("textbox", { name: "Label" })).toHaveCount(0);
  });

  test("embeds and document links survive a cut and paste; pasted into a field that can't hold them, they drop", async ({ page, admin }) => {
    const target = await admin.post("/api/articles", { data: { title: uniqueTitle("Target") } });
    const article = (await target.json()) as { id: string; title: string };
    const file = await uploaded(admin, "library", `${uniqueTitle("pic").replace(/\W+/g, "-")}.png`);
    const linked = { type: "link", attrs: { doc: { relationTo: "articles", value: article.id } } };
    const sent = doc(
      p("see this", [linked]),
      { type: "relationship", attrs: { relationTo: "articles", value: article.id } },
      { type: "upload", attrs: { relationTo: "library", value: file.id, fields: { caption: "A caption" } } },
      { type: "block", attrs: { blockType: "note", fields: { label: "Hi" } } },
    );
    // `text` in a Prose row takes every feature but links to nothing and offers no blocks or files.
    const story = await newStory(admin, { body: sent, sections: [{ blockType: "prose", text: doc({ type: "paragraph" }) }] });
    /** The stored body without what the server and the editor add: the block's id, the trailing paragraph. */
    const bodyNow = async () => {
      const got = structuredClone((await read(admin, story.id)).body) as Node;
      for (const n of got?.content ?? []) if (n.type === "block") delete n.attrs?.id;
      if (got?.content?.at(-1)?.type === "paragraph" && !got.content.at(-1)!.content) got.content.pop();
      return got;
    };
    // As the server keeps it: the Note with its default filled in.
    const want = structuredClone(sent);
    want.content![3].attrs!.fields = { label: "Hi", tone: "calm" };
    expect(await bodyNow()).toEqual(want);
    await signIn(page, "editor");
    await page.goto(story.href);
    const body = editorOf(page, "Body");
    await expect(body.getByRole("textbox", { name: "Label" })).toHaveValue("Hi");

    // Cut whole, the body is empty; pasted back, every node is there again and saved as it was.
    await body.getByText("see this").click();
    await page.keyboard.press("ControlOrMeta+A");
    await clip(page, "cut", body, body, async () => {
      await expect(body.getByRole("textbox", { name: "Label" })).toHaveCount(0);
      await expect(body.getByRole("link", { name: article.title })).toHaveCount(0);
    });
    await expect(body.getByRole("textbox", { name: "Label" })).toHaveValue("Hi");
    await expect(body.getByRole("textbox", { name: "Caption" })).toHaveValue("A caption");
    await expect(body.getByRole("link", { name: article.title })).toBeVisible();
    await expect.poll(bodyNow, { timeout: 3 * INTERVAL + 5000 }).toEqual(want);

    // Copied into a field that can't link to articles or hold files or Notes: only the text lands.
    const text = editorOf(page, "Text");
    await body.getByText("see this").click();
    await page.keyboard.press("ControlOrMeta+A");
    await clip(page, "copy", body, text, () => text.click());
    await expect(text).toContainText("see this");
    const sections = async () => JSON.stringify((await read(admin, story.id)).sections);
    await expect.poll(sections, { timeout: 3 * INTERVAL + 5000 }).toContain("see this");
    expect(await sections()).not.toMatch(/"(relationship|upload|block|link)"/);
    await expect(text.locator(".rt-embed, .rt-node, a")).toHaveCount(0);

    // Dragged over from the body, the same: the text lands again, nothing else does.
    await body.getByText("see this").click();
    await page.keyboard.press("ControlOrMeta+A");
    await dropCopy(page, body, text);
    await expect.poll(async () => (await sections()).split("see this").length - 1, { timeout: 3 * INTERVAL + 5000 }).toBe(2);
    expect(await sections()).not.toMatch(/"(relationship|upload|block|link)"/);
    await expect(text.locator(".rt-embed, .rt-node, a")).toHaveCount(0);
    // Neither copy changed the body.
    expect(await bodyNow()).toEqual(want);
  });

  test("a new document's block node leaves out a default the caller may not write", async ({ page }) => {
    await signIn(page, "editor");
    // Every write and its answer: the first autosave of a new document is its POST.
    const saves: { status: number; sent: { body?: Node } }[] = [];
    page.on("response", (r) => {
      const m = r.request().method();
      if ((m === "POST" || m === "PATCH") && new URL(r.url()).pathname.startsWith("/api/stories"))
        saves.push({ status: r.status(), sent: r.request().postDataJSON() as { body?: Node } });
    });
    await page.goto("/admin/collections/stories/new/");
    await page.getByLabel("Title").fill(uniqueTitle("New story"));
    const bar = toolbarOf(page, "Body");
    await editorOf(page, "Body").click();
    await bar.getByRole("button", { name: "Insert", exact: true }).click();
    await bar.getByRole("button", { name: "Note" }).click();
    // The field no one may set on create shows its default, read-only.
    const tone = editorOf(page, "Body").getByRole("textbox", { name: "Tone" });
    await expect(tone).toHaveValue("calm");
    await expect(tone).not.toBeEditable();
    await editorOf(page, "Body").getByRole("textbox", { name: "Label" }).fill("Hi");
    const note = (s: { sent: { body?: Node } }) => s.sent.body?.content?.find((n) => n.type === "block")?.attrs;
    const labelled = () => saves.find((s) => (note(s)?.fields as { label?: string } | undefined)?.label === "Hi");
    await expect.poll(labelled, { timeout: 3 * INTERVAL + 5000 }).toBeTruthy();
    expect(note(labelled()!)).toEqual({ blockType: "note", fields: { label: "Hi" } });
    expect(saves.map((s) => s.status).filter((st) => st >= 400)).toEqual([]);
  });

  test("paste from HTML drops styles and scripts", async ({ page, admin }) => {
    const story = await newStory(admin);
    await signIn(page, "editor");
    page.on("dialog", () => {
      throw new Error("a pasted script ran");
    });
    await page.goto(story.href);
    const body = editorOf(page, "Body");
    await body.click();
    await paste(body, {
      html: '<meta charset="utf-8"><style>p{color:red}</style><script>alert(1)</script><p style="color:red;font-family:Comic Sans" onclick="alert(1)"><b>Word</b> <span style="background:yellow">doc</span><img src="x" onerror="alert(1)"></p><iframe src="https://example.com"></iframe><h2 class="x">Title</h2>',
    });
    await storedAs(
      admin,
      story.id,
      "body",
      doc(
        { type: "paragraph", content: [{ type: "text", text: "Word", marks: [{ type: "bold" }] }, { type: "text", text: " doc" }] },
        { type: "heading", attrs: { level: 2 }, content: [{ type: "text", text: "Title" }] },
      ),
    );
    expect(await body.evaluate((el) => el.querySelectorAll("[style], [onclick], [onerror], script, iframe, img").length)).toBe(0);
  });

  test("pasted formatting the field doesn't allow is dropped", async ({ page, admin }) => {
    const story = await newStory(admin);
    await signIn(page, "editor");
    await page.goto(story.href);
    const plain = editorOf(page, "Plain");
    await plain.click();
    await paste(plain, { html: '<h2>Head</h2><ul><li><b>one</b> <u>two</u> <a href="https://example.com">three</a></li></ul>' });
    await storedAs(admin, story.id, "plain", doc(p("Head"), { type: "paragraph", content: [{ type: "text", text: "one", marks: [{ type: "bold" }] }, { type: "text", text: " two three" }] }));
  });

  test("a pasted image file uploads to the field's first upload collection; with upload off it's refused with a message", async ({ page, admin }) => {
    const story = await newStory(admin);
    await signIn(page, "editor");
    await page.goto(story.href);
    const name = `${uniqueTitle("pasted").replace(/\W+/g, "-")}.png`;
    const file = { name, type: "image/png", base64: PNG.toString("base64") };

    const plain = editorOf(page, "Plain");
    await plain.click();
    await paste(plain, { file });
    await expect(page.getByText(`${name} can't be added here: Plain doesn't take files.`)).toBeVisible();

    const body = editorOf(page, "Body");
    await body.click();
    await paste(body, { file });
    await expect(page.getByText(`${name} uploaded to Library.`)).toBeVisible({ timeout: 15_000 });
    const found = (await (await admin.get(`/api/library?where[filename][equals]=${name}&depth=0`)).json()) as { docs: { id: string }[] };
    expect(found.docs).toHaveLength(1);
    await expect
      .poll(async () => ((await read(admin, story.id)).body as Node | undefined)?.content?.find((n) => n.type === "upload")?.attrs, { timeout: 3 * INTERVAL + 5000 })
      .toEqual({ relationTo: "library", value: found.docs[0].id });
    expect((await read(admin, story.id)).plain).toBeUndefined();
  });

  for (const first of ["paragraph", "heading"] as const)
    test(`list keys on a ${first}-first item: Enter, Tab, Shift+Tab, Backspace`, async ({ page, admin }) => {
      const block = (text: string): Node => (first === "heading" ? { type: "heading", attrs: { level: 3 }, content: [{ type: "text", text }] } : p(text));
      const item = (...content: Node[]): Node => ({ type: "listItem", content });
      const list = (...items: Node[]): Node => ({ type: "bulletList", content: items });
      const story = await newStory(admin, { body: doc(list(item(block("one")), item(block("two")))) });
      await signIn(page, "editor");
      await page.goto(story.href);
      const body = editorOf(page, "Body");
      await body.getByText("two").click();
      await page.keyboard.press(KEY.end);

      await page.keyboard.press("Enter");
      await page.keyboard.type("three");
      // A new item after the heading is a paragraph: that's what typing below a heading gives.
      const third = first === "heading" ? p("three") : block("three");
      await storedAs(admin, story.id, "body", doc(list(item(block("one")), item(block("two")), item(third))));

      await page.keyboard.press("Tab");
      await storedAs(admin, story.id, "body", doc(list(item(block("one")), item(block("two"), list(item(third))))));

      await page.keyboard.press("Shift+Tab");
      await storedAs(admin, story.id, "body", doc(list(item(block("one")), item(block("two")), item(third))));

      // ListKeymap: Backspace at the start of the last item lifts it out of the list, and again
      // joins it to the item above.
      await page.keyboard.press(KEY.home);
      await page.keyboard.press("Backspace");
      // The editor's empty paragraph below a last list isn't stored; below a paragraph it stays.
      await storedAs(admin, story.id, "body", doc(list(item(block("one")), item(block("two"))), third, { type: "paragraph" }));
      await page.keyboard.press("Backspace");
      await storedAs(admin, story.id, "body", doc(list(item(block("one")), item(block("twothree")))));
    });

  test("a rich text field in a collapsed block row, expanded and collapsed, three autosave intervals: nothing written", async ({ page, admin }) => {
    const text = doc(p("as stored", [{ type: "italic" }, { type: "bold" }]), { type: "orderedList", attrs: { start: 1 }, content: [{ type: "listItem", content: [p("x")] }] });
    const story = await newStory(admin, { sections: [{ blockType: "prose", text }] });
    await signIn(page, "editor");
    const seen = writes(page);
    await page.goto(story.href);
    const toggle = page.getByRole("button", { name: /^Prose/ });
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await toggle.click();
    await expect(editorOf(page, "Text")).toBeVisible();
    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await page.waitForTimeout(3 * INTERVAL + 500);
    expect(seen).toEqual([]);
  });

  test("using the toolbar and opening nodes without changing anything writes nothing", async ({ page, admin }) => {
    const target = await admin.post("/api/articles", { data: { title: uniqueTitle("Target") } });
    const article = (await target.json()) as { id: string; title: string };
    const file = await uploaded(admin, "library", `${uniqueTitle("pic").replace(/\W+/g, "-")}.png`);
    const story = await newStory(admin, {
      body: doc(
        p("a"),
        { type: "relationship", attrs: { relationTo: "articles", value: article.id } },
        { type: "upload", attrs: { relationTo: "library", value: file.id } },
        { type: "block", attrs: { blockType: "note", fields: { label: "x" } } },
      ),
    });
    await signIn(page, "editor");
    const seen = writes(page);
    await page.goto(story.href);
    const body = editorOf(page, "Body");
    // The titles are shown, from the document's own read.
    await expect(body.getByRole("link", { name: article.title })).toBeVisible();
    await expect(body.getByRole("link", { name: file.filename })).toBeVisible();
    const bar = toolbarOf(page, "Body");
    await bar.getByRole("button", { name: "Insert", exact: true }).click();
    await page.keyboard.press("Escape");
    await bar.getByRole("button", { name: "Link", exact: true }).click();
    await page.getByRole("dialog", { name: "Link" }).getByRole("button", { name: "Cancel" }).click();
    await bar.getByRole("combobox", { name: "Text style" }).focus();
    await bar.getByRole("combobox", { name: "Text style" }).press("ArrowRight");
    await body.getByRole("textbox", { name: "Label" }).focus();
    await page.waitForTimeout(3 * INTERVAL + 500);
    expect(seen).toEqual([]);
  });

  test("no CSP violation from the editor", async ({ page, admin, csp }) => {
    const story = await newStory(admin);
    await signIn(page, "editor");
    await page.goto(story.href);
    const styles = await page.locator("style").count();
    const body = editorOf(page, "Body");
    await body.click();
    await page.keyboard.type("Hello");
    const bar = toolbarOf(page, "Body");
    await bar.getByRole("button", { name: "Bold", exact: true }).click();
    await bar.getByRole("button", { name: "Table", exact: true }).click();
    await paste(body, { html: '<p style="color:red">styled</p><style>body{display:none}</style>' });
    await bar.getByRole("button", { name: "Link", exact: true }).click();
    await page.getByRole("dialog", { name: "Link" }).getByRole("button", { name: "Cancel" }).click();
    expect(await page.locator("style").count()).toBe(styles);
    expect(csp).toEqual([]);
  });
});
