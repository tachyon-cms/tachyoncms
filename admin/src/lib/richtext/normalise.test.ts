import type { JSONContent } from "@tiptap/core";
import { describe, expect, test } from "vitest";
import type { LinkCache } from "#lib/form/values.ts";
import type { Field } from "#lib/session.svelte.ts";
import field from "./field.json";
import { canonical, disallowed, forEditor, normalise, plainText } from "./normalise.ts";

type Fixture = {
  name: string;
  stored: JSONContent;
  editorOutput: JSONContent;
  canonical: JSONContent;
  edited?: { output: JSONContent; expected: JSONContent };
};

const fixtures = Object.values(import.meta.glob<Fixture>("./fixtures/*.json", { eager: true, import: "default" }));
const named = fixtures.map((f) => [f.name, f] as const);
const edited = fixtures.filter((f) => f.edited).map((f) => [f.name, f.edited!] as const);
const body = field as Field;

test("the fixtures cover every node and mark the server takes", () => {
  const seen = new Set<string>();
  const visit = (n: JSONContent) => {
    seen.add(n.type!);
    for (const m of n.marks ?? []) seen.add(m.type);
    for (const c of n.content ?? []) visit(c);
  };
  for (const f of fixtures) visit(f.stored);
  const all = "doc paragraph text heading bulletList orderedList listItem taskList taskItem blockquote horizontalRule hardBreak codeBlock table tableRow tableCell tableHeader relationship block upload bold italic underline strike subscript superscript code link";
  expect([...seen].sort()).toEqual(all.split(" ").sort());
});

test.each(named)("%s: canonical(stored) == canonical(normalise(editorOutput))", (_, f) => {
  expect(canonical(f.stored)).toEqual(f.canonical);
  expect(canonical(normalise(f.editorOutput, [], body))).toEqual(f.canonical);
});

test.each(edited)("%s: normalise(edited.output) == edited.expected", (_, e) => {
  expect(normalise(e.output, [], body)).toEqual(e.expected);
});

describe("normalise", () => {
  test("remembers the documents it turns into ids", () => {
    const cache: LinkCache = new Map();
    const out = normalise(
      { type: "doc", content: [{ type: "relationship", attrs: { relationTo: "authors", value: { id: "a1", name: "Ann" } } }] },
      [],
      body,
      cache,
    );
    expect(out.content?.[0].attrs).toEqual({ relationTo: "authors", value: "a1" });
    expect(cache.has("authors:a1")).toBe(true);
  });

  test("without a field, node values still become ids", () => {
    const doc = { relationTo: "posts", value: { id: "p1" } };
    const out = normalise({
      type: "doc",
      content: [{ type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "link", attrs: { href: null, doc } }] }] }],
    }, []);
    expect(out.content?.[0].content?.[0].marks?.[0].attrs).toEqual({ doc: { relationTo: "posts", value: "p1" } });
  });

  test("a link with neither href nor doc gets no href key", () => {
    const out = normalise({
      type: "doc",
      content: [{ type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "link", attrs: { href: null, doc: null } }] }] }],
    }, []);
    expect(out.content?.[0].content?.[0].marks?.[0].attrs).not.toHaveProperty("href");
  });

  test.each([
    ["an unknown node type", { type: "doc", content: [{ type: "image", attrs: { src: "/a.png" } }] }, /node type "image"/],
    ["an unknown mark type", { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "highlight" }] }] }] }, /mark type "highlight"/],
    ["an extra node key", { type: "doc", content: [{ type: "paragraph", extra: 1 }] }, /key "extra" on "paragraph"/],
    ["text on a paragraph", { type: "doc", content: [{ type: "paragraph", text: "x" }] }, /key "text" on "paragraph"/],
    ["content in a leaf", { type: "doc", content: [{ type: "horizontalRule", content: [] }] }, /key "content" on "horizontalRule"/],
  ])("throws on %s", (_, doc, message) => {
    expect(() => normalise(doc as JSONContent, [])).toThrow(message);
  });

  test.each([
    ['js" onload="x', undefined],
    ["a".repeat(33), undefined],
    ["c b", undefined],
    [7, undefined],
    ["c++", "c++"],
    ["Objective_C-2", "Objective_C-2"],
    ["", ""],
  ])("a code block language %j is sent as %j", (language, sent) => {
    const out = normalise({ type: "doc", content: [{ type: "codeBlock", attrs: { language }, content: [{ type: "text", text: "x" }] }] }, []);
    expect(out.content?.[0].attrs?.language).toBe(sent);
  });

  test("leaves its input as it was", () => {
    const input: JSONContent = { type: "doc", content: [{ type: "orderedList", attrs: { start: 1, type: "a" }, content: [] }] };
    const copy = structuredClone(input);
    normalise(input, [], body);
    expect(input).toEqual(copy);
  });
});

describe("canonical", () => {
  test("drops each default and null, keeps the rest", () => {
    const cell = (attrs: Record<string, unknown>) => ({
      type: "doc",
      content: [{ type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", attrs, content: [{ type: "paragraph" }] }] }] }],
    });
    expect(canonical(cell({ colspan: 1, rowspan: 1, colwidth: null }))).toEqual(canonical(cell({})));
    expect(canonical(cell({})).content?.[0].content?.[0].content?.[0]).not.toHaveProperty("attrs");
    expect(canonical(cell({ colspan: 2, rowspan: 3, colwidth: [10, 20] })).content?.[0].content?.[0].content?.[0].attrs).toEqual({
      colspan: 2,
      rowspan: 3,
      colwidth: [10, 20],
    });
  });

  test("keeps start 0 and a checked item", () => {
    const doc = {
      type: "doc",
      content: [
        { type: "orderedList", attrs: { start: 0 }, content: [] },
        { type: "taskList", content: [{ type: "taskItem", attrs: { checked: true }, content: [] }] },
      ],
    };
    expect(canonical(doc)).toEqual(doc);
  });

  test("orders marks as the server's reader does", () => {
    const names = ["superscript", "subscript", "code", "link", "strike", "underline", "italic", "bold"];
    const doc = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "x", marks: names.map((type) => ({ type })) }] }] };
    // As `normal.rs` `ORDER` sorts them: marks it doesn't list come first, in the order given.
    const sorted = ["superscript", "subscript", "bold", "italic", "underline", "strike", "link", "code"];
    expect(canonical(doc).content?.[0].content?.[0].marks?.map((m) => m.type)).toEqual(sorted);
  });

  test("merges adjacent text only when its marks match", () => {
    const doc = {
      type: "doc",
      content: [
        {
          type: "paragraph",
          content: [
            { type: "text", text: "a", marks: [{ type: "italic" }, { type: "bold" }] },
            { type: "text", text: "b", marks: [{ type: "bold" }, { type: "italic" }] },
            { type: "text", text: "c", marks: [{ type: "bold" }] },
            { type: "text", text: "d", marks: [{ type: "link", attrs: { href: "/a", newTab: true } }] },
            { type: "text", text: "e", marks: [{ type: "link", attrs: { newTab: true, href: "/a" } }] },
            { type: "text", text: "f", marks: [{ type: "link", attrs: { href: "/b" } }] },
          ],
        },
      ],
    };
    expect(canonical(doc).content?.[0].content).toEqual([
      { type: "text", text: "ab", marks: [{ type: "bold" }, { type: "italic" }] },
      { type: "text", text: "c", marks: [{ type: "bold" }] },
      { type: "text", text: "de", marks: [{ type: "link", attrs: { href: "/a", newTab: true } }] },
      { type: "text", text: "f", marks: [{ type: "link", attrs: { href: "/b" } }] },
    ]);
  });
});

describe("forEditor", () => {
  test.each([[{ type: "doc" }], [{ type: "doc", content: [] }]])("%j gets one empty paragraph", (doc) => {
    expect(forEditor(doc)).toEqual({ type: "doc", content: [{ type: "paragraph" }] });
  });

  test("a doc with content is the same object", () => {
    const doc = { type: "doc", content: [{ type: "paragraph" }] };
    expect(forEditor(doc)).toBe(doc);
  });
});

describe("plainText", () => {
  test("reads text by block, line breaks kept", () => {
    const doc = {
      type: "doc",
      content: [
        { type: "heading", attrs: { level: 2 }, content: [{ type: "text", text: "Title" }] },
        { type: "paragraph", content: [{ type: "text", text: "a", marks: [{ type: "bold" }] }, { type: "hardBreak" }, { type: "text", text: "b" }] },
        { type: "bulletList", content: [{ type: "listItem", content: [{ type: "paragraph", content: [{ type: "text", text: "one" }] }] }] },
        { type: "paragraph" },
      ],
    };
    expect(plainText(doc)).toBe("Title\na\nb\none");
  });

  test("anything that isn't a document reads as nothing", () => {
    expect(plainText(null)).toBe("");
    expect(plainText("x")).toBe("");
  });
});

describe("disallowed", () => {
  const doc = {
    type: "doc",
    content: [
      { type: "table", content: [{ type: "tableRow", content: [{ type: "tableCell", content: [{ type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "code" }] }] }] }] }] },
      { type: "taskList", content: [{ type: "taskItem", content: [{ type: "paragraph", content: [{ type: "text", text: "y", marks: [{ type: "bold" }] }] }] }] },
    ],
  };
  test("names each feature used that the field doesn't allow, once, in order", () => {
    expect(disallowed(doc, ["bold"])).toEqual(["table", "code", "taskList"]);
  });
  test("every feature is allowed when the field names none", () => {
    expect(disallowed(doc, undefined)).toEqual([]);
  });
});
