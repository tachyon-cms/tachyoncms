// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { SvelteSet } from "svelte/reactivity";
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

test("each tab names the panel it controls", () => {
  renderField("tabs", { name: undefined, label: undefined, tabs }, {});
  for (const name of ["Content", "SEO", "More"]) {
    const panel = document.getElementById(tab(name).getAttribute("aria-controls") ?? "");
    expect(panel?.getAttribute("role")).toBe("tabpanel");
    expect(panel?.getAttribute("aria-labelledby")).toBe(tab(name).id);
  }
});

test("a selected tab that goes away leaves the last one selected", async () => {
  const r = renderField("tabs", { name: undefined, label: undefined, tabs }, {});
  await fireEvent.click(tab("More"));
  r.setField({ type: "tabs", tabs: tabs.slice(0, 2) });
  await tick();
  expect(tab("SEO").getAttribute("aria-selected")).toBe("true");
  expect(tab("SEO").tabIndex).toBe(0);
  expect(screen.getByRole("tabpanel", { name: "SEO" })).toBeTruthy();
});

test("children are asked by data path: a named tab nests, an unnamed one doesn't", () => {
  const asked: string[] = [];
  const fieldState = (_f: unknown, path: string) => {
    asked.push(path);
    return { readOnly: false, errors: path === "seo.title" ? ["is too long"] : [], access: { create: true, update: true } };
  };
  renderField("tabs", { name: undefined, label: undefined, tabs }, {}, { path: "", fieldState });
  expect(asked).toEqual(expect.arrayContaining(["body", "seo.title", "note"]));
  expect(asked).not.toContain("title");
  expect(screen.getByLabelText("Title").getAttribute("aria-invalid")).toBe("true");
  expect(screen.getByText("Title is too long")).toBeTruthy();
});

test("a tab with an error is named (has errors)", async () => {
  let paths = $state(["seo.title"]);
  renderField("tabs", { name: undefined, label: undefined, tabs }, {}, { path: "", context: { errorPaths: () => paths } });
  expect(tab("SEO (has errors)")).toBeTruthy();
  expect(tab("Content").getAttribute("aria-selected")).toBe("true");
  paths = [];
  await tick();
  expect(tab("SEO")).toBeTruthy();
});

test("a tab the form asks to open is selected", async () => {
  const open = new SvelteSet<unknown>();
  const r = renderField("tabs", { name: undefined, label: undefined, tabs }, {}, { path: "", context: { open } });
  open.add(r.field().tabs![2]);
  await tick();
  expect(tab("More").getAttribute("aria-selected")).toBe("true");
  // Asked again after moving away, it's selected again.
  await fireEvent.click(tab("Content"));
  open.clear();
  open.add(r.field().tabs![2]);
  await tick();
  expect(tab("More").getAttribute("aria-selected")).toBe("true");
  expect(screen.getByRole("tabpanel", { name: "More" })).toBeTruthy();
});
