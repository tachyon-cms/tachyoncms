import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import fixtures from "./fixtures/permalink.json";
import { fillUrl } from "./permalink.ts";

test.each(fixtures)("$name", ({ fields, url, values, expected }) => {
  expect(fillUrl(fields as Field[], url, values)).toBe(expected);
});
