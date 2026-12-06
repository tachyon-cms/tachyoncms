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

test("a group's children are asked by their data path", () => {
  const asked: string[] = [];
  const fieldState = (_f: unknown, path: string) => {
    asked.push(path);
    return { readOnly: false, errors: ["is required"], access: { create: true, update: true } };
  };
  renderField("group", { fields: [{ name: "title", type: "text" }] }, {}, { path: "seo", fieldState });
  expect(asked).toEqual(["seo.title"]);
  expect(screen.getByText("Title is required")).toBeTruthy();
});

test("editing a field tells the form, which clears its errors; each field is found by its data path", async () => {
  const edited: string[] = [];
  const { container } = renderField("group", { fields: [{ name: "title", type: "text" }] }, {}, { path: "seo", context: { edited: (p) => edited.push(p) } });
  expect(container.querySelector('[data-path="seo.title"] input')).toBe(screen.getByLabelText("Title"));
  await fireEvent.input(screen.getByLabelText("Title"), { target: { value: "x" } });
  expect(edited).toEqual(["seo.title"]);
});
