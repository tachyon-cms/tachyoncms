// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { afterEach, expect, test } from "vitest";
import { renderField } from "./test-utils.svelte.ts";

afterEach(cleanup);

const tabs = [
  { label: "Content", fields: [{ name: "body", type: "text" }] },
  { name: "seo", label: "SEO", fields: [{ name: "title", type: "text" }] },
  { label: "More", fields: [{ name: "note", type: "text" }] },
];
const tab = (name: string) => screen.getByRole("tab", { name });

test("named tab nests data like a group", async () => {
  const r = renderField("tabs", { name: undefined, label: undefined, tabs }, { other: 1 });
  await fireEvent.input(screen.getByLabelText("Body"), { target: { value: "b" } });
  await fireEvent.click(tab("SEO"));
  await fireEvent.input(screen.getByLabelText("Title"), { target: { value: "t" } });
  expect(r.emitted()).toEqual({ other: 1, body: "b", seo: { title: "t" } });
});

test("tabs: arrow keys move, aria-selected", async () => {
  renderField("tabs", { name: undefined, label: undefined, tabs }, {});
  expect(screen.getByRole("tablist")).toBeTruthy();
  expect(tab("Content").getAttribute("aria-selected")).toBe("true");
  expect(tab("Content").tabIndex).toBe(0);
  expect(tab("SEO").tabIndex).toBe(-1);
  expect(screen.getByRole("tabpanel", { name: "Content" })).toBeTruthy();

  tab("Content").focus();
  await fireEvent.keyDown(tab("Content"), { key: "ArrowRight" });
  expect(document.activeElement).toBe(tab("SEO"));
  expect(tab("SEO").getAttribute("aria-selected")).toBe("true");
  expect(tab("Content").getAttribute("aria-selected")).toBe("false");
  expect(screen.getByRole("tabpanel", { name: "SEO" })).toBeTruthy();

  await fireEvent.keyDown(tab("SEO"), { key: "End" });
  expect(document.activeElement).toBe(tab("More"));
  await fireEvent.keyDown(tab("More"), { key: "ArrowRight" });
  expect(document.activeElement).toBe(tab("Content"));
  await fireEvent.keyDown(tab("Content"), { key: "ArrowLeft" });
  expect(document.activeElement).toBe(tab("More"));
  await fireEvent.keyDown(tab("More"), { key: "Home" });
  expect(tab("Content").getAttribute("aria-selected")).toBe("true");
});
