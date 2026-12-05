// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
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
