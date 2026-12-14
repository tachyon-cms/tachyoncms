// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import { TEMPLATES } from "#lib/setup/templates.ts";
import Templates from "./Templates.svelte";

const fetchMock = vi.fn<typeof fetch>();
beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
});
afterEach(() => {
  cleanup();
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

const entry = (slug: string, builtin = false): SchemaEntry =>
  ({ id: slug, schemaVersion: 1, builtin, dataOnly: [], schema: { slug, fields: [] } }) as SchemaEntry;

test("the dialog names the clashes and offers no Add", () => {
  const schemas = [entry("users", true), ...TEMPLATES[0].entries.map((e) => entry(e.slug))];
  render(Templates, { props: { schemas, onclose: vi.fn() } });
  const dialog = screen.getByRole("dialog", { name: "Start from a template" });
  const business = within(dialog).getByRole("group", { name: "Business" });
  expect(business.textContent).toContain(
    "Business can't be added: this site already has media, pages and site. Templates are for a fresh site, or one without those content types.",
  );
  expect(within(business).queryByRole("button")).toBeNull();
  // Each template lists the content types it adds.
  expect(within(dialog).getByRole("group", { name: "Docs" }).textContent).toContain("Sections");
  expect(within(dialog).getByRole("group", { name: "Blog" }).textContent).toContain("Categories");
  // Blog and Docs clash too (media, site), so none can be added; nothing was sent.
  expect(within(dialog).queryByRole("button", { name: /^Add/ })).toBeNull();
  expect(fetchMock).not.toHaveBeenCalled();
});

test("on a fresh install each template has its Add", () => {
  render(Templates, { props: { schemas: [entry("users", true)], onclose: vi.fn() } });
  for (const name of ["Blog", "Business", "Docs"]) expect(screen.getByRole("button", { name: `Add ${name}` })).toBeTruthy();
});
