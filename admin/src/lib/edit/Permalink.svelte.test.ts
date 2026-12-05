// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import Permalink from "./Permalink.svelte";

afterEach(cleanup);

const fields: Field[] = [
  { name: "title", type: "text" },
  { name: "slug", type: "slug", label: "URL name" },
];
const line = () => screen.getByText(/^Permalink:/).textContent?.replace(/\s+/g, " ").trim();

test("a new document's permalink waits for the first save", () => {
  render(Permalink, { props: { fields, url: "/blog/{slug}", values: {}, mode: "create" } });
  expect(line()).toBe("Permalink: (set when you first save)");
});

test("a saved document names the field its permalink waits on", () => {
  render(Permalink, { props: { fields, url: "/blog/{slug}", values: { slug: "" }, mode: "edit" } });
  expect(line()).toBe("Permalink: (no permalink until URL name is filled in)");
});

test("Edit shows only with somewhere to go", () => {
  const { unmount } = render(Permalink, { props: { fields, url: "/blog/{slug}", values: { slug: "a" }, mode: "edit" } });
  expect(screen.queryByRole("button")).toBeNull();
  unmount();
  render(Permalink, { props: { fields, url: "/blog/{slug}", values: { slug: "a" }, mode: "edit", onedit: () => {} } });
  expect(screen.getByRole("button", { name: "Edit permalink" })).toBeTruthy();
});

test("a placeholder naming no field it can fill from says only that there's none yet", () => {
  render(Permalink, { props: { fields, url: "/blog/{secret}", values: {}, mode: "edit" } });
  expect(line()).toBe("Permalink: (no permalink yet)");
});
