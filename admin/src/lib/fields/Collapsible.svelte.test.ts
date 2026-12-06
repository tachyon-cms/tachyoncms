// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { SvelteSet } from "svelte/reactivity";
import { afterEach, expect, test } from "vitest";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);

const fields = [{ name: "note", type: "text" }];

test("collapsible starts closed with initiallyCollapsed", async () => {
  const r = renderField("collapsible", { name: undefined, label: "More", initiallyCollapsed: true, fields }, {});
  const button = screen.getByRole("button", { name: "More" });
  expect(button.getAttribute("aria-expanded")).toBe("false");
  // Closed, its editors stay in place (hidden), so what they hold still counts on save.
  const input = screen.getByLabelText("Note");
  expect(input.closest("[hidden]")).toBeTruthy();
  await fireEvent.click(button);
  expect(button.getAttribute("aria-expanded")).toBe("true");
  expect(input.closest("[hidden]")).toBeNull();
  await fireEvent.input(input, { target: { value: "x" } });
  expect(r.emitted()).toEqual({ note: "x" });
});

test("collapsible starts open without initiallyCollapsed", () => {
  renderField("collapsible", { name: undefined, label: "More", fields }, {});
  expect(screen.getByRole("button", { name: "More" }).getAttribute("aria-expanded")).toBe("true");
});

test("a collapsible with admin.readOnly makes its children read-only", () => {
  // In a group, so the collapsible is drawn as a form draws it, its readOnly worked out there.
  renderField("group", { fields: [{ type: "collapsible", label: "More", admin: { readOnly: true }, fields }] }, {});
  expect(screen.getByLabelText("Note").getAttribute("aria-readonly")).toBe("true");
});

test("a collapsible the form asks to open opens", async () => {
  const open = new SvelteSet<unknown>();
  const r = renderField("collapsible", { name: undefined, label: "More", initiallyCollapsed: true, fields }, {}, { context: { open } });
  const button = screen.getByRole("button", { name: "More" });
  open.add(r.field());
  await tick();
  expect(button.getAttribute("aria-expanded")).toBe("true");
  // Closed again and asked again, it opens again.
  await fireEvent.click(button);
  open.clear();
  open.add(r.field());
  await tick();
  expect(button.getAttribute("aria-expanded")).toBe("true");
});
