// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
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
const answer = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });
/** The install's schemas, as the dialog fetches them when it opens. */
const install = (schemas: SchemaEntry[]) =>
  fetchMock.mockImplementation(async (url, init) =>
    !init?.method || init.method === "GET"
      ? answer(200, String(url).includes("/access") ? { collections: {}, globals: {}, schemas: true } : { id: "u1", docs: schemas })
      : answer(201, {}),
  );
const posts = () => fetchMock.mock.calls.filter(([, init]) => init?.method === "POST");

test("the dialog names the clashes and offers no Add", async () => {
  install([entry("users", true), ...TEMPLATES[0].entries.map((e) => entry(e.slug))]);
  render(Templates, { props: { onclose: vi.fn() } });
  const dialog = screen.getByRole("dialog", { name: "Start from a template" });
  const business = await within(dialog).findByRole("group", { name: "Business" });
  expect(business.textContent).toContain(
    "Business can't be added: this site already has media, pages and site. Templates are for a fresh site, or one without those content types.",
  );
  expect(within(business).queryByRole("button")).toBeNull();
  // Each template lists the content types it adds.
  expect(within(dialog).getByRole("group", { name: "Docs" }).textContent).toContain("Sections");
  expect(within(dialog).getByRole("group", { name: "Blog" }).textContent).toContain("Categories");
  // Blog and Docs clash too (media, site), so none can be added; nothing was sent.
  expect(within(dialog).queryByRole("button", { name: /^Add/ })).toBeNull();
  // It read the list fresh, and sent nothing.
  expect(fetchMock.mock.calls.map(([url, init]) => `${init?.method ?? "GET"} ${url}`)).toEqual(["GET /api/admin/collections"]);
});

test("on a fresh install each template has its Add", async () => {
  install([entry("users", true)]);
  render(Templates, { props: { onclose: vi.fn() } });
  for (const name of ["Blog", "Business", "Docs"]) expect(await screen.findByRole("button", { name: `Add ${name}` })).toBeTruthy();
});

test("a list that won't load says why and offers to try again", async () => {
  fetchMock.mockResolvedValueOnce(answer(503, { title: "Busy", detail: "The server is busy." }));
  render(Templates, { props: { onclose: vi.fn() } });
  const dialog = screen.getByRole("dialog", { name: "Start from a template" });
  await vi.waitFor(() => expect(within(dialog).getByRole("alert").textContent).toContain("The server is busy."));
  expect(within(dialog).queryByRole("group")).toBeNull();
  expect(within(dialog).getByRole("button", { name: "Close" })).toBeTruthy();
  install([entry("users", true)]);
  await fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
  expect(await within(dialog).findByRole("button", { name: "Add Docs" })).toBeTruthy();
  expect(within(dialog).queryByRole("alert")).toBeNull();
});

test("a content type made elsewhere while the dialog was open stops the template there", async () => {
  install([entry("users", true)]);
  render(Templates, { props: { onclose: vi.fn() } });
  await fireEvent.click(await screen.findByRole("button", { name: "Add Blog" }));
  fetchMock.mockImplementation(async (url, init) =>
    init?.method === "POST"
      ? JSON.parse(String(init.body)).slug === "categories"
        ? answer(409, { title: "Conflict", code: "taken", detail: "collection `categories` already exists" })
        : answer(201, {})
      : answer(200, String(url).includes("/access") ? { collections: {}, globals: {}, schemas: true } : { id: "u1", docs: [] }),
  );
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Categories couldn't be added: collection categories already exists"));
  expect(posts().map(([, init]) => JSON.parse(String(init!.body)).slug)).toEqual(["media", "categories"]);
});

test("focus lands on the first template once the list is in, as the checking line goes", async () => {
  install([entry("users", true)]);
  render(Templates, { props: { onclose: vi.fn() } });
  const add = await screen.findByRole("button", { name: "Add Blog" });
  await vi.waitFor(() => expect(document.activeElement).toBe(add));
});

test("Try again keeps focus in the dialog, whether the list then loads or fails again", async () => {
  fetchMock.mockResolvedValueOnce(answer(503, { title: "Busy", detail: "The server is busy." }));
  render(Templates, { props: { onclose: vi.fn() } });
  let again = await screen.findByRole("button", { name: "Try again" });
  await vi.waitFor(() => expect(document.activeElement).toBe(again));
  // Fails again: focus is on the new Try again, not the page.
  fetchMock.mockResolvedValueOnce(answer(503, { title: "Busy", detail: "Still busy." }));
  again.focus();
  await fireEvent.click(again);
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Still busy."));
  again = screen.getByRole("button", { name: "Try again" });
  await vi.waitFor(() => expect(document.activeElement).toBe(again));
  // Then loads: focus is on the first template.
  install([entry("users", true)]);
  again.focus();
  await fireEvent.click(again);
  const add = await screen.findByRole("button", { name: "Add Blog" });
  await vi.waitFor(() => expect(document.activeElement).toBe(add));
});
