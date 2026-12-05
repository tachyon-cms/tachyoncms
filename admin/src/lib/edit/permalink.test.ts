import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import fixtures from "./fixtures/permalink.json";
import { fillUrl, waitingOn } from "./permalink.ts";

// An upload's built-ins come as the schema list's `dataOnly`, beside its own fields.
test.each(fixtures)("$name", (f) => {
  const fields = [...f.fields, ...((f as { dataOnly?: unknown[] }).dataOnly ?? [])] as Field[];
  expect(fillUrl(fields, f.url, f.values)).toBe(f.expected);
});

test("the field a permalink waits on is the first placeholder without a value", () => {
  const fields: Field[] = [
    { name: "section", type: "text" },
    { name: "slug", type: "slug", label: "URL name" },
  ];
  expect(waitingOn(fields, "/{section}/{slug}", { section: "news" })?.label).toBe("URL name");
  // Each has one, but together they make no path: nothing to fill in, so no field is named.
  expect(waitingOn(fields, "/{section}/{slug}", { section: "..", slug: "a" })).toBeUndefined();
  // A placeholder naming no field this caller can fill from, or one never closed.
  expect(waitingOn(fields, "/{hidden}", {})).toBeUndefined();
  expect(waitingOn(fields, "/{slug", {})).toBeUndefined();
});
