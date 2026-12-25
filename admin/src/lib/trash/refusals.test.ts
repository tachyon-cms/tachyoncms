import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { refusals } from "./refusals";

test("refusals tag the copy and keep an unknown prefix raw", () => {
  const fields: Field[] = [{ name: "title", type: "text" }];
  expect(
    refusals(
      fields,
      [
        { path: "title", message: "the draft: is required" },
        { path: "title", message: "the published copy: is too long" },
        { path: "gone", message: "something else" },
      ],
      [],
    ),
  ).toEqual([
    { label: "Title", known: true, copy: "draft", message: "is required" },
    { label: "Title", known: true, copy: "published", message: "is too long" },
    { label: "gone", known: false, copy: null, message: "something else" },
  ]);
});
