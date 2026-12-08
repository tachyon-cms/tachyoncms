// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, expect, test, vi } from "vitest";
import { clientCheck } from "#lib/form/checks.ts";
import { session } from "#lib/session.svelte.ts";
import Combobox from "#lib/ui/Combobox.svelte";
import { failuresOf } from "./invalid.svelte.ts";
import { editorFor, registry } from "./registry.ts";
import Text from "./Text.svelte";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);

const typeIn = (el: HTMLElement, value: string) => fireEvent.input(el, { target: { value } });
const label = () => screen.getByLabelText(/^Thing/);
const group = () => screen.getByRole("group", { name: /^Thing/ });

type Kind = {
  type: string;
  extra?: Record<string, unknown>;
  /** The element that carries the field's description and errors. */
  control?: () => HTMLElement;
  /** The element that says it's read-only, when not the control. */
  ro?: () => HTMLElement;
  enter: () => Promise<unknown>;
  expected: unknown;
  placeholder?: boolean;
};

const SCALAR_KINDS: Kind[] = [
  { type: "text", enter: () => typeIn(label(), "hi"), expected: "hi", placeholder: true },
  { type: "textarea", enter: () => typeIn(label(), "two\nlines"), expected: "two\nlines", placeholder: true },
  {
    type: "number",
    enter: async () => {
      await typeIn(label(), "12.5");
      await fireEvent.blur(label());
    },
    expected: 12.5,
    placeholder: true,
  },
  { type: "checkbox", enter: () => fireEvent.click(label()), expected: true },
  { type: "boolean", enter: () => fireEvent.click(label()), expected: true },
  { type: "date", extra: { dateOnly: true }, enter: () => typeIn(label(), "2026-03-08"), expected: "2026-03-08" },
  { type: "email", enter: () => typeIn(label(), "a@b.co"), expected: "a@b.co", placeholder: true },
  { type: "url", enter: () => typeIn(label(), "https://x.test/"), expected: "https://x.test/", placeholder: true },
  {
    type: "select",
    extra: { options: ["one", { label: "Two", value: "two" }] },
    enter: () => fireEvent.change(label(), { target: { value: "two" } }),
    expected: "two",
  },
  {
    type: "radio",
    extra: { options: ["left", { label: "Right", value: "right" }] },
    control: () => screen.getByRole("radiogroup", { name: /^Thing/ }),
    enter: () => fireEvent.click(screen.getByLabelText("Right")),
    expected: "right",
  },
  { type: "code", extra: { language: "html" }, enter: () => typeIn(label(), "<p>"), expected: "<p>", placeholder: true },
  {
    type: "json",
    enter: async () => {
      await typeIn(label(), '{"a": [1]}');
      await fireEvent.blur(label());
    },
    expected: { a: [1] },
  },
  {
    type: "point",
    control: group,
    ro: () => screen.getByLabelText("Longitude"),
    enter: async () => {
      await typeIn(screen.getByLabelText("Longitude"), "-0.1276");
      await typeIn(screen.getByLabelText("Latitude"), "51.5072");
    },
    expected: [-0.1276, 51.5072],
  },
  { type: "slug", enter: () => typeIn(label(), "my-post"), expected: "my-post", placeholder: true },
];

test.each(SCALAR_KINDS)("$type renders label, description, (required), placeholder; emits value; honours readOnly; shows errors", async (k) => {
  const admin = { description: "Some help", placeholder: k.placeholder ? "Type here" : undefined };
  const control = k.control ?? label;

  const { emitted } = renderField(k.type, { ...k.extra, required: true, admin });
  expect(control().textContent + (control().getAttribute("aria-label") ?? "")).not.toContain("undefined");
  expect(screen.getByText("(required)")).toBeTruthy();
  const described = control().getAttribute("aria-describedby") ?? "";
  expect(described.split(" ").map((id) => document.getElementById(id)?.textContent)).toContain("Some help");
  if (k.placeholder) expect(label().getAttribute("placeholder")).toBe("Type here");
  await k.enter();
  expect(emitted()).toEqual(k.expected);
  cleanup();

  // Read-only: still there to focus and copy, marked for assistive tech, never disabled.
  renderField(k.type, { ...k.extra, admin }, k.expected, { readOnly: true });
  const ro = (k.ro ?? control)();
  // A date or time input takes only the native attribute; ARIA doesn't allow aria-readonly there.
  if (k.type === "date") expect([ro.hasAttribute("readonly"), ro.hasAttribute("aria-readonly")]).toEqual([true, false]);
  else expect(ro.getAttribute("aria-readonly")).toBe("true");
  expect(ro.hasAttribute("disabled")).toBe(false);
  cleanup();

  renderField(k.type, { ...k.extra, admin }, undefined, { errors: ["is required"] });
  expect(screen.getByText("Thing is required")).toBeTruthy();
  expect(control().getAttribute("aria-invalid")).toBe("true");
  const ids = (control().getAttribute("aria-describedby") ?? "").split(" ");
  expect(ids.map((id) => document.getElementById(id)?.textContent)).toContain("Thing is required");
});

test("admin.hidden isn't rendered, and a kind nothing edits has no editor", () => {
  expect(editorFor({ name: "f", type: "text", admin: { hidden: true } })).toBeUndefined();
  expect(editorFor({ name: "f", type: "nothingEditsThis" })).toBeUndefined();
  expect(registry.text).toBe(Text);
});

test("number keeps partial input and errors on non-numbers on blur", async () => {
  const { emitted, invalid } = renderField("number", {}, 3);
  const box = label() as HTMLInputElement;
  expect(box.value).toBe("3");
  expect(box.getAttribute("inputmode")).toBe("decimal");
  await typeIn(box, "1.");
  expect(box.value).toBe("1.");
  expect(emitted()).toBe(1);
  await typeIn(box, "-");
  expect(box.value).toBe("-");
  expect(screen.queryByText(/expected a number/)).toBeNull();
  await typeIn(box, "abc");
  await fireEvent.blur(box);
  expect(screen.getByText("Thing expected a number")).toBeTruthy();
  expect(box.value).toBe("abc");
  // The value is still the last number, so the form is told the entry can't be saved.
  expect(emitted()).toBe(1);
  expect(invalid.get("f")?.message).toBe("expected a number");
  await typeIn(box, "");
  await fireEvent.blur(box);
  expect(screen.queryByText(/expected a number/)).toBeNull();
  expect(emitted()).toBeNull();
  expect(invalid.size).toBe(0);
  cleanup();
  renderField("number", { integer: true });
  expect(label().getAttribute("inputmode")).toBe("numeric");
});

test("hasMany chips: Enter adds, Backspace on empty removes", async () => {
  const { emitted } = renderField("text", { hasMany: true }, undefined);
  const box = label();
  await typeIn(box, "red");
  await fireEvent.keyDown(box, { key: "Enter" });
  await typeIn(box, "blue");
  await fireEvent.keyDown(box, { key: "Enter" });
  expect(emitted()).toEqual(["red", "blue"]);
  expect((box as HTMLInputElement).value).toBe("");
  await fireEvent.keyDown(box, { key: "Backspace" });
  expect(emitted()).toEqual(["red"]);
  await fireEvent.click(screen.getByRole("button", { name: "Remove red" }));
  expect(emitted()).toEqual([]);
  cleanup();

  const numbers = renderField("number", { hasMany: true }, [1]);
  await typeIn(label(), "x");
  await fireEvent.keyDown(label(), { key: "Enter" });
  expect(screen.getByText("Thing expected a number")).toBeTruthy();
  await typeIn(label(), "2.5");
  await fireEvent.keyDown(label(), { key: "Enter" });
  expect(numbers.emitted()).toEqual([1, 2.5]);
  expect(screen.queryByText(/expected a number/)).toBeNull();
});

test("slug with from and empty sends nothing and shows the hint", async () => {
  const fields = [{ name: "title", type: "text", label: "Headline" }];
  const { emitted } = renderField("slug", { from: "title" }, undefined, { mode: "create", fields });
  expect(screen.getByText("Made from Headline when you first save")).toBeTruthy();
  await typeIn(label(), "x");
  expect(screen.queryByText(/Made from/)).toBeNull();
  await typeIn(label(), "");
  expect(emitted()).toBeUndefined();
  expect(screen.getByText("Made from Headline when you first save")).toBeTruthy();
  cleanup();
  // Only the first save makes one: an edit leaves an empty slug empty.
  renderField("slug", { from: "title" }, undefined, { mode: "edit", fields });
  expect(screen.queryByText(/Made from/)).toBeNull();
});

test("json shows Not valid JSON: <message>", async () => {
  const { emitted } = renderField("json", {}, { a: 1 });
  const box = label() as HTMLTextAreaElement;
  expect(JSON.parse(box.value)).toEqual({ a: 1 });
  expect(box.getAttribute("spellcheck")).toBe("false");
  await typeIn(box, "{");
  await fireEvent.blur(box);
  expect(screen.getByText(/^Thing not valid JSON: .+/)).toBeTruthy();
  expect(emitted()).toEqual({ a: 1 });
  await typeIn(box, "");
  await fireEvent.blur(box);
  expect(emitted()).toBeNull();
});

test("point stores [lng, lat] within ranges", async () => {
  const { emitted } = renderField("point", {}, [10, 20]);
  const lng = screen.getByLabelText("Longitude");
  expect((lng as HTMLInputElement).value).toBe("10");
  await typeIn(lng, "200");
  await fireEvent.blur(lng);
  expect(screen.getByText("Longitude must be at most 180")).toBeTruthy();
  expect(emitted()).toEqual([10, 20]);
  await typeIn(screen.getByLabelText("Latitude"), "-91");
  await fireEvent.blur(screen.getByLabelText("Latitude"));
  expect(screen.getByText("Latitude must be at least -90")).toBeTruthy();
  await typeIn(lng, "180");
  await typeIn(screen.getByLabelText("Latitude"), "-90");
  expect(emitted()).toEqual([180, -90]);
  await typeIn(lng, "");
  await typeIn(screen.getByLabelText("Latitude"), "");
  expect(emitted()).toBeNull();
});

test("url Open link only for http(s), noopener", () => {
  renderField("url", {}, "https://example.com/a");
  const open = screen.getByRole("link", { name: /Open/ });
  expect(open.getAttribute("href")).toBe("https://example.com/a");
  expect(open.getAttribute("target")).toBe("_blank");
  expect(open.getAttribute("rel")).toBe("noopener noreferrer");
  cleanup();
  renderField("url", {}, "javascript:alert(1)");
  expect(screen.queryByRole("link")).toBeNull();
});

test("length_counts_code_points_like_the_server", () => {
  expect(clientCheck({ type: "text", maxLength: 5 }, "😀😀😀😀😀", { draft: false })).toBeNull();
  expect(clientCheck({ type: "text", maxLength: 4 }, "😀😀😀😀😀", { draft: false })).not.toBeNull();
});

test("the counter reads 5 / 5 for five emoji", () => {
  render(Text, {
    props: { field: { name: "t", type: "text", maxLength: 5 }, path: "t", value: "😀😀😀😀😀", readOnly: false, errors: [], access: { create: true, update: true } },
  });
  expect(screen.getByText("5 / 5")).toBeTruthy();
});

test("dateOnly never shifts a day", async () => {
  const resolved = Intl.DateTimeFormat.prototype.resolvedOptions;
  const tz0 = process.env.TZ;
  try {
    for (const tz of ["Pacific/Auckland", "America/Los_Angeles"]) {
      // The zone as dates.ts reads it, and as `Date` would use it.
      process.env.TZ = tz;
      vi.spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions").mockImplementation(function (this: Intl.DateTimeFormat) {
        return { ...resolved.call(this), timeZone: tz };
      });
      const { emitted } = renderField("date", { dateOnly: true }, "2026-03-08");
      expect((label() as HTMLInputElement).value).toBe("2026-03-08");
      await typeIn(label(), "2026-03-09");
      await fireEvent.blur(label());
      expect(emitted()).toBe("2026-03-09");
      cleanup();
      vi.restoreAllMocks();
    }
  } finally {
    process.env.TZ = tz0;
    vi.restoreAllMocks();
  }
});

test("a date-time is entered in the browser's zone, shown beside it, and stored in UTC", async () => {
  const { emitted, set } = renderField("date", {}, "2026-03-07T20:00:00Z", { timeZone: "Pacific/Auckland" });
  const date = screen.getByLabelText("Date") as HTMLInputElement;
  const time = screen.getByLabelText("Time") as HTMLInputElement;
  expect([date.value, time.value]).toEqual(["2026-03-08", "09:00"]);
  expect(screen.getByText("Pacific/Auckland")).toBeTruthy();
  await typeIn(time, "10:30");
  expect(emitted()).toBe("2026-03-07T21:30:00.000Z");
  // The server's answer, written another way, leaves the inputs as they are.
  set("2026-03-07T21:30:00Z");
  await Promise.resolve();
  expect(time.value).toBe("10:30");
  await typeIn(date, "");
  expect(emitted()).toBeNull();
});

test("$user.id on create shows You (set on save) and isn't sent", () => {
  const owner = { relationTo: "users", default: "$user.id", access: { create: false, update: false } };
  const { emitted } = renderField("relationship", owner, undefined, { mode: "create" });
  const box = label() as HTMLInputElement;
  expect(box.value).toBe("You (set on save)");
  expect(box.getAttribute("aria-readonly")).toBe("true");
  expect(emitted()).toBeUndefined();
  cleanup();
  // On edit, the stored user by the title the read gave.
  renderField("relationship", owner, "u1", { mode: "edit", links: new Map([["users:u1", { title: "Ada Admin" }]]) });
  expect((label() as HTMLInputElement).value).toBe("Ada Admin");
});

test("virtual shows the value as read, read-only", () => {
  renderField("text", { virtual: "author.name" }, "Ada");
  expect((label() as HTMLInputElement).value).toBe("Ada");
  expect(label().getAttribute("aria-readonly")).toBe("true");
});

test("select multiple: up to 8 options a checkbox list, over 8 a combobox with chips", async () => {
  const few = renderField("select", { multiple: true, options: ["a", "b", "c"] }, ["b"]);
  expect(group()).toBeTruthy();
  expect((screen.getByLabelText("b") as HTMLInputElement).checked).toBe(true);
  await fireEvent.click(screen.getByLabelText("c"));
  await fireEvent.click(screen.getByLabelText("b"));
  expect(few.emitted()).toEqual(["c"]);
  cleanup();

  const options = Array.from({ length: 9 }, (_, i) => ({ label: `Colour ${i + 1}`, value: `c${i + 1}` }));
  const { emitted } = renderField("select", { multiple: true, options }, ["c1"]);
  const box = screen.getByRole("combobox", { name: /^Thing/ });
  expect(screen.getByText("Colour 1")).toBeTruthy();
  await typeIn(box, "colour 9");
  const list = await screen.findByRole("listbox");
  expect(within(list).getAllByRole("option").map((o) => o.textContent)).toEqual(["Colour 9"]);
  await fireEvent.keyDown(box, { key: "ArrowDown" });
  expect(box.getAttribute("aria-activedescendant")).toBe(within(list).getByRole("option").id);
  await fireEvent.keyDown(box, { key: "Enter" });
  expect(emitted()).toEqual(["c1", "c9"]);
  await fireEvent.click(screen.getByRole("button", { name: "Remove Colour 1" }));
  expect(emitted()).toEqual(["c9"]);
  // Chosen ones aren't offered again.
  await typeIn(box, "colour 9");
  expect(await screen.findByText("No matches")).toBeTruthy();
});

test("the combobox follows ARIA 1.2: expanded, active option, Escape closes", async () => {
  const picked: string[] = [];
  render(Combobox, {
    props: {
      label: "Find",
      search: async (q: string) => ["apple", "apricot", "banana"].filter((s) => s.startsWith(q)).map((s) => ({ value: s, label: s })),
      onpick: (o: { value: string }) => picked.push(o.value),
    },
  });
  const box = screen.getByRole("combobox", { name: "Find" });
  expect(box.getAttribute("aria-expanded")).toBe("false");
  await typeIn(box, "ap");
  await screen.findByRole("listbox");
  expect(box.getAttribute("aria-expanded")).toBe("true");
  expect(box.getAttribute("aria-controls")).toBe(screen.getByRole("listbox").id);
  await fireEvent.keyDown(box, { key: "ArrowDown" });
  await fireEvent.keyDown(box, { key: "ArrowDown" });
  const active = document.getElementById(box.getAttribute("aria-activedescendant") ?? "");
  expect(active?.textContent).toBe("apricot");
  expect(active?.getAttribute("aria-selected")).toBe("true");
  await fireEvent.keyDown(box, { key: "Escape" });
  expect(box.getAttribute("aria-expanded")).toBe("false");
  await typeIn(box, "ban");
  await fireEvent.click(await screen.findByRole("option", { name: "banana" }));
  expect(picked).toEqual(["banana"]);
  expect((box as HTMLInputElement).value).toBe("banana");
  expect(box.getAttribute("aria-expanded")).toBe("false");
});

test("an entry that can't be read is reported to the form until it's fixed", async () => {
  const point = renderField("point", {}, [10, 20]);
  await typeIn(screen.getByLabelText("Longitude"), "west");
  expect(point.invalid.get("f")?.message).toBe("Longitude expected a number");
  await typeIn(screen.getByLabelText("Longitude"), "11");
  expect(point.invalid.size).toBe(0);
  cleanup();

  const json = renderField("json", {}, { a: 1 });
  await typeIn(label(), "{");
  expect(json.invalid.get("f")?.message).toMatch(/^not valid JSON: /);
  await typeIn(label(), "[]");
  expect(json.invalid.size).toBe(0);
});

test("what's typed survives a save that hands back the same value", async () => {
  for (const [type, start, typed, box] of [
    ["number", 3, "3x", () => label()],
    ["point", [10, 20], "west", () => screen.getByLabelText("Longitude")],
    ["json", { a: 1 }, "{", () => label()],
  ] as const) {
    const { set } = renderField(type, {}, structuredClone(start));
    await typeIn(box(), typed);
    // markSaved hands back a new copy of the value the form already held.
    set(structuredClone(start));
    await Promise.resolve();
    expect((box() as HTMLInputElement).value).toBe(typed);
    cleanup();
  }
});

test("Enter in the combobox never submits the form: it picks the active or only match", async () => {
  const picked: string[] = [];
  const submitted = vi.fn((e: Event) => e.preventDefault());
  const form = document.createElement("form");
  form.addEventListener("submit", submitted);
  document.body.append(form);
  render(Combobox, {
    target: form,
    props: {
      label: "Find",
      search: async (q: string) => ["apple", "apricot", "banana"].filter((s) => s.startsWith(q)).map((s) => ({ value: s, label: s })),
      onpick: (o: { value: string }) => picked.push(o.value),
    },
  });
  const box = screen.getByRole("combobox", { name: "Find" });
  // An empty status is there from the start, so "No matches" is announced when it's set.
  const status = screen.getByRole("status");
  expect(status.textContent).toBe("");
  const enter = () => fireEvent.keyDown(box, { key: "Enter" });
  await typeIn(box, "ap");
  await screen.findByRole("listbox");
  expect(await enter()).toBe(false);
  expect(picked).toEqual([]);
  await typeIn(box, "ban");
  await screen.findByRole("option", { name: "banana" });
  await enter();
  expect(picked).toEqual(["banana"]);
  await typeIn(box, "zz");
  await vi.waitFor(() => expect(status.textContent).toBe("No matches"));
  expect(await enter()).toBe(false);
  expect(picked).toEqual(["banana"]);
  form.remove();
});

test("a read-only editor never reports what it shows as unreadable", async () => {
  // Stored out of range: nothing typed it, and a read-only field isn't saved.
  const { invalid } = renderField("point", {}, [500, 20], { readOnly: true });
  expect(invalid.size).toBe(0);
  // Tabbing through it doesn't flag the stored value either.
  const lng = screen.getByLabelText("Longitude");
  await fireEvent.blur(lng);
  expect(screen.queryByText(/must be at most/)).toBeNull();
  await fireEvent.focusOut(lng, { relatedTarget: null });
  expect(screen.queryByText(/must be at most/)).toBeNull();
});

test("editors that swap paths keep each other's unread entries", async () => {
  const invalid: SvelteMap<string, { message: string; owner: object }> = new SvelteMap();
  const a = renderField("number", {}, 1, { invalid, path: "items.0.n" });
  const b = renderField("number", {}, 2, { invalid, path: "items.1.n" });
  const [boxA, boxB] = screen.getAllByLabelText(/^Thing/);
  await typeIn(boxA, "1x");
  await typeIn(boxB, "2x");
  expect([...invalid.keys()].sort()).toEqual(["items.0.n", "items.1.n"]);
  a.setPath("items.1.n");
  b.setPath("items.0.n");
  await tick();
  expect([...invalid.keys()].sort()).toEqual(["items.0.n", "items.1.n"]);
  await typeIn(boxA, "1");
  await typeIn(boxB, "2");
  expect(invalid.size).toBe(0);
});

test("the failures list an unread entry at any depth, in field order", () => {
  const owner = {};
  const invalid = new Map([
    ["items.0.n", { message: "expected a number", owner }],
    ["gone", { message: "expected a number", owner }],
    ["n", { message: "expected a number", owner }],
  ]);
  const fields = [
    { name: "title", type: "text" },
    { name: "n", type: "number" },
    { name: "items", type: "array" },
  ];
  // An unread entry at a field's own path stands in for its check, which reads the old value;
  // one deeper down leaves the check to run, so a row count still shows.
  const check = (f: { name?: string }) => (f.name === "n" ? "never asked" : f.name === "items" ? "needs 3 rows" : "is required");
  expect(failuresOf(fields, invalid, check, session.schemas)).toEqual([
    { path: "title", message: "is required" },
    { path: "n", message: "expected a number" },
    { path: "items.0.n", message: "expected a number" },
    { path: "items", message: "needs 3 rows" },
    { path: "gone", message: "expected a number" },
  ]);
});

test("the failures under one field list in row order, whatever order they came in", () => {
  const owner = {};
  const invalid = new Map([
    ["items.10.n", { message: "expected a number", owner }],
    ["items.1.n", { message: "expected a number", owner }],
    ["items.0.n", { message: "expected a number", owner }],
  ]);
  expect(failuresOf([{ name: "items", type: "array" }], invalid, () => null, session.schemas).map((e) => e.path)).toEqual([
    "items.0.n",
    "items.1.n",
    "items.10.n",
  ]);
});

test("the failures match fields inside rows, collapsibles and tabs by their data paths", () => {
  const owner = {};
  const invalid = new Map([
    ["seo.n", { message: "expected a number", owner }],
    ["n", { message: "expected a number", owner }],
    ["g.m", { message: "expected a number", owner }],
  ]);
  const fields = [
    { type: "row", fields: [{ name: "title", type: "text" }] },
    { type: "collapsible", label: "More", fields: [{ name: "n", type: "number" }] },
    {
      type: "tabs",
      tabs: [
        { label: "Plain", fields: [{ name: "body", type: "text" }] },
        { name: "seo", label: "SEO", fields: [{ name: "n", type: "number" }, { name: "title", type: "text" }] },
      ],
    },
    { name: "g", type: "group", fields: [{ name: "m", type: "number" }] },
  ];
  const asked: string[] = [];
  const check = (_f: unknown, path: string) => (asked.push(path), path.endsWith("title") ? "is required" : null);
  expect(failuresOf(fields, invalid, check, session.schemas)).toEqual([
    { path: "title", message: "is required" },
    { path: "n", message: "expected a number" },
    { path: "seo.n", message: "expected a number" },
    { path: "seo.title", message: "is required" },
    { path: "g.m", message: "expected a number" },
  ]);
  // Each leaf is asked by its data path, except those whose own entry wasn't read.
  expect(asked).toEqual(["title", "body", "seo.title"]);
});

test("a half-filled point names the empty axis once the pair is left", async () => {
  renderField("point", {}, null);
  const [lng, lat] = [screen.getByLabelText("Longitude"), screen.getByLabelText("Latitude")];
  await typeIn(lng, "1");
  // Moving on to the other axis isn't leaving the pair.
  await fireEvent.focusOut(lng, { relatedTarget: lat });
  expect(screen.queryByText("Latitude is required")).toBeNull();
  await fireEvent.focusOut(lng, { relatedTarget: null });
  expect(screen.getByText("Latitude is required")).toBeTruthy();
});

test("Enter after a pick in a single-pick combobox submits the form", async () => {
  const submitted = vi.fn((e: Event) => e.preventDefault());
  const form = document.createElement("form");
  form.addEventListener("submit", submitted);
  document.body.append(form);
  render(Combobox, {
    target: form,
    props: {
      label: "Find",
      search: async (q: string) => ["apple", "banana"].filter((s) => s.startsWith(q)).map((s) => ({ value: s, label: s })),
      onpick: () => {},
    },
  });
  const box = screen.getByRole("combobox", { name: "Find" });
  await typeIn(box, "ban");
  await fireEvent.click(await screen.findByRole("option", { name: "banana" }));
  expect((box as HTMLInputElement).value).toBe("banana");
  expect(await fireEvent.keyDown(box, { key: "Enter" })).toBe(true);
  // Typed again, the text is a search once more.
  await typeIn(box, "banan");
  await screen.findByRole("option", { name: "banana" });
  await fireEvent.keyDown(box, { key: "Escape" });
  expect(await fireEvent.keyDown(box, { key: "Enter" })).toBe(false);
  form.remove();
});

test("the failures check each row's fields, leaving out what a condition hides in that row", () => {
  const fields = [
    { name: "title", type: "text" },
    {
      name: "items",
      type: "array",
      minRows: 3,
      fields: [
        { name: "kind", type: "select", options: ["plain", "linked"] },
        { type: "row", fields: [{ name: "href", type: "url", required: true, admin: { condition: { field: "items.kind", equals: "linked" } } }] },
      ],
    },
    { name: "layout", type: "blocks", blocks: [{ slug: "cta", fields: [{ name: "text", type: "text", required: true }] }] },
  ];
  const doc = { items: [{ kind: "linked" }, { kind: "plain" }], layout: [{ blockType: "cta" }] };
  const check = (f: { name?: string; required?: boolean; minRows?: unknown }, path: string) =>
    f.required ? `${path} is required` : f.minRows ? "needs 3 rows" : null;
  // Row 2's link is hidden there, so it can't block the save; row 1's shows.
  expect(failuresOf(fields, new Map(), check, session.schemas, doc)).toEqual([
    { path: "items.0.href", message: "items.0.href is required" },
    { path: "items", message: "needs 3 rows" },
    { path: "layout.0.text", message: "layout.0.text is required" },
  ]);
});

test("the failures reach a list inside a block inside an array, with its own row's conditions", () => {
  const fields = [
    {
      name: "items",
      type: "array",
      fields: [
        {
          name: "layout",
          type: "blocks",
          blocks: [
            {
              slug: "sec",
              fields: [
                {
                  name: "links",
                  type: "array",
                  fields: [
                    { name: "kind", type: "select" },
                    { name: "href", type: "url", required: true, admin: { condition: { field: "items.layout.links.kind", equals: "linked" } } },
                  ],
                },
              ],
            },
          ],
        },
      ],
    },
  ];
  const doc = { items: [{ layout: [{ blockType: "sec", links: [{ kind: "plain" }, { kind: "linked" }] }] }] };
  const check = (f: { type: string; required?: unknown }, path: string) => (f.required ? `${path} is required` : null);
  expect(failuresOf(fields, new Map(), check, session.schemas, doc)).toEqual([{ path: "items.0.layout.0.links.1.href", message: "items.0.layout.0.links.1.href is required" }]);
});

test("the combobox shows only the latest search's answer, whichever comes back first", async () => {
  const pending: Record<string, { ok: (o: { value: string; label: string }[]) => void; fail: (e: Error) => void }> = {};
  render(Combobox, {
    props: {
      label: "Find",
      search: (q: string) => new Promise((ok, fail) => (pending[q] = { ok, fail })),
      onpick: () => {},
    },
  });
  const settled = () => new Promise((r) => setTimeout(r, 0));
  const box = screen.getByRole("combobox", { name: "Find" });
  const status = screen.getByRole("status");
  await typeIn(box, "a");
  await typeIn(box, "ab");
  pending.ab.ok([{ value: "ab", label: "Abbey" }]);
  await vi.waitFor(() => expect(screen.getByRole("option", { name: "Abbey" })).toBeTruthy());
  // The first search answers last: it's ignored.
  pending.a.ok([{ value: "a", label: "Apple" }]);
  // Long enough for the late answer to land and render, had it counted.
  await settled();
  expect(screen.queryByRole("option", { name: "Apple" })).toBeNull();
  expect(status.textContent).toBe("1 result");
  // An older failure doesn't replace a newer success either.
  await typeIn(box, "abb");
  await typeIn(box, "abbe");
  pending.abbe.ok([{ value: "abbe", label: "Abbey Road" }]);
  await vi.waitFor(() => expect(screen.getByRole("option", { name: "Abbey Road" })).toBeTruthy());
  pending.abb.fail(new Error("offline"));
  await settled();
  expect(status.textContent).toBe("1 result");
  expect(screen.getByRole("option", { name: "Abbey Road" })).toBeTruthy();
});
