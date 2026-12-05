import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { clientCheck } from "./checks.ts";

const full = { draft: false };
const draft = { draft: true };

test("required is skipped on a draft save", () => {
  const title: Field = { name: "title", type: "text", required: true };
  for (const v of [undefined, null, "", "  "]) {
    expect(clientCheck(title, v, full)).toBe("is required");
    expect(clientCheck(title, v, draft)).toBeNull();
  }
  expect(clientCheck(title, "x", full)).toBeNull();
  // U+FEFF isn't whitespace to the server, though JS trim() strips it.
  const bom = String.fromCodePoint(0xfeff);
  expect(clientCheck(title, bom, full)).toBeNull();
  const body: Field = { name: "body", type: "richText", required: true };
  expect(clientCheck(body, { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: bom }] }] }, full)).toBeNull();
  // Everything else is still checked on a draft, as the server does.
  expect(clientCheck({ ...title, maxLength: 1 }, "ab", draft)).toBe("must be at most 1 characters");
});

test("required on lists and rich text", () => {
  for (const f of [
    { name: "tags", type: "text", hasMany: true },
    { name: "n", type: "number", hasMany: true },
    { name: "rel", type: "relationship", relationTo: "posts", hasMany: true },
    { name: "pick", type: "select", options: ["a"], multiple: true },
    { name: "items", type: "array", fields: [] },
    { name: "layout", type: "blocks", blocks: [] },
  ] as Field[]) {
    expect(clientCheck({ ...f, required: true }, [], full)).toBe("is required");
    expect(clientCheck(f, [], full)).toBeNull();
  }
  // An empty list is a value for a field that isn't a list.
  expect(clientCheck({ name: "data", type: "json", required: true }, [], full)).toBeNull();
  const body: Field = { name: "body", type: "richText", required: true };
  const blank = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: " " }, { type: "hardBreak" }] }] };
  expect(clientCheck(body, { type: "doc" }, full)).toBe("is required");
  expect(clientCheck(body, blank, full)).toBe("is required");
  expect(clientCheck(body, { type: "doc", content: [{ type: "horizontalRule" }] }, full)).toBeNull();
});

test("lengths count code points, not UTF-16 units", () => {
  const f: Field = { name: "t", type: "textarea", minLength: 2, maxLength: 3 };
  expect(clientCheck(f, "😀😀😀", full)).toBeNull();
  expect(clientCheck(f, "😀", full)).toBe("must be at least 2 characters");
  expect(clientCheck(f, "abcd", full)).toBe("must be at most 3 characters");
  // A blank that isn't required is still a value, so its length counts.
  expect(clientCheck(f, "", full)).toBe("must be at least 2 characters");
  expect(clientCheck({ ...f, type: "text", hasMany: true }, ["ab", "abcd"], full)).toBe("must be at most 3 characters");
});

test("numbers: min, max, integer", () => {
  const f: Field = { name: "n", type: "number", min: 0, max: 10.5, integer: true };
  expect(clientCheck(f, 1.5, full)).toBe("expected a whole number");
  expect(clientCheck(f, -1, full)).toBe("must be at least 0");
  expect(clientCheck({ ...f, integer: false }, 11, full)).toBe("must be at most 10.5");
  expect(clientCheck(f, 0, full)).toBeNull();
  expect(clientCheck({ ...f, hasMany: true }, [1, 20], full)).toBe("must be at most 10.5");
});

test("rows: minRows and maxRows", () => {
  const items: Field = { name: "items", type: "array", fields: [], minRows: 1, maxRows: 2 };
  expect(clientCheck({ ...items, minRows: 2 }, [{}], full)).toBe("must have at least 2 rows");
  expect(clientCheck({ ...items, maxRows: 1 }, [{}, {}], full)).toBe("must have at most 1 row");
  expect(clientCheck(items, [{}], full)).toBeNull();
  // Not required: an empty list still has too few rows.
  expect(clientCheck(items, [], full)).toBe("must have at least 1 row");
  for (const f of [
    { name: "tags", type: "text", hasMany: true, maxRows: 1 },
    { name: "rel", type: "upload", relationTo: "media", hasMany: true, maxRows: 1 },
    { name: "layout", type: "blocks", blocks: [], maxRows: 1 },
  ] as Field[])
    expect(clientCheck(f, ["a", "b"], full)).toBe("must have at most 1 row");
});

test("email shape, as the server's is_email", () => {
  const f: Field = { name: "e", type: "email" };
  for (const ok of ["a@b.co", "first.last+tag@sub.example.org", "é@exämple.com"]) expect(clientCheck(f, ok, full)).toBeNull();
  const bad = ["a@b@c.co", "a@b", "@b.co", "a@.b.co", "a@b.co.", "a b@c.co", "<a>@b.co", 'a"@b.co', "plain", `${"a".repeat(250)}@b.co`];
  // Characters that hide or disguise: zero-width space, a bidi override, a soft hyphen, a
  // variation selector (a combining mark), a tag character.
  bad.push(...[0x200b, 0x202e, 0xad, 0xfe0f, 0xe0041].map((c) => `a${String.fromCodePoint(c)}@b.co`));
  for (const v of bad) expect(clientCheck(f, v, full)).toBe("expected an email address");
});

test("URL shape: http or https with a host", () => {
  const f: Field = { name: "u", type: "url" };
  for (const ok of ["https://example.com", "http://localhost:8080/x?y#z"]) expect(clientCheck(f, ok, full)).toBeNull();
  for (const bad of ["example.com", "ftp://example.com", "javascript:alert(1)", "mailto:a@b.co", "https://"])
    expect(clientCheck(f, bad, full)).toBe("expected an http or https URL");
});
