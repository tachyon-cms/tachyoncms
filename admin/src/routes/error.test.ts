import { expect, test } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import { session } from "#lib/session.svelte.ts";
import { handleError } from "../hooks.client.ts";

type Caught = Parameters<typeof handleError>[0];
const caught = (c: object) => handleError(c as Caught);

test("an API error keeps its words and request ID", () =>
  expect(caught({ kind: "unknown", error: new ApiError({ status: 500, title: "Boom", requestId: "r9" }) })).toEqual({
    message: "Boom",
    requestId: "r9",
  }));

test("SvelteKit's 404 gets the admin's words", () =>
  expect(caught({ kind: "framework", error: { status: 404, message: "Not Found" } })).toEqual({
    message: "There's no admin page at this address.",
  }));

test("anything else is said plainly", () =>
  expect(caught({ kind: "unknown", error: new TypeError("x") })).toEqual({
    message: "Something went wrong in the admin. Try again, and if it keeps happening, report it.",
  }));

test.each([
  "Failed to fetch dynamically imported module: https://cms.test/admin/_app/immutable/nodes/2.js",
  "error loading dynamically imported module: https://cms.test/admin/_app/immutable/nodes/2.js",
  "Importing a module script failed.",
])("a missing chunk says the admin was updated: %s", (message) => {
  session.appUpdated = false;
  expect(caught({ kind: "unknown", error: new TypeError(message) })).toEqual({
    message: "The admin was updated since this page loaded. Reload to continue.",
  });
  expect(session.appUpdated).toBe(true);
});
