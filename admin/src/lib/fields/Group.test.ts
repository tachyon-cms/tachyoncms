// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, expect, test } from "vitest";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);

test("a group nests its children under its name, in a fieldset named by its label", async () => {
  const r = renderField("group", { fields: [{ name: "title", type: "text" }] }, undefined, { path: "seo" });
  expect(screen.getByRole("group", { name: "Thing" })).toBeTruthy();
  await fireEvent.input(screen.getByLabelText("Title"), { target: { value: "Hi" } });
  expect(r.emitted()).toEqual({ title: "Hi" });
});

test("a read-only group makes its children read-only", () => {
  renderField("group", { fields: [{ name: "title", type: "text" }] }, {}, { readOnly: true });
  expect(screen.getByLabelText("Title").getAttribute("aria-readonly")).toBe("true");
});
