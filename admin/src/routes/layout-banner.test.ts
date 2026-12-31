// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { createRawSnippet, flushSync } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import { said } from "#lib/ui/announce.svelte.ts";
import Layout from "./+layout.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
vi.stubGlobal("matchMedia", () => ({ addEventListener() {}, removeEventListener() {} }));

const children = createRawSnippet(() => ({ render: () => "<p>screen</p>" }));
const show = () => render(Layout, { props: { data: {}, children } as never });

beforeEach(() => {
  Object.assign(session, {
    me: { id: "u1", email: "ann@example.com", role: "author" },
    access: { collections: {}, globals: {}, schemas: false, users: false },
    schemas: [],
    accessNotice: null,
  });
});
afterEach(cleanup);

const region = () => screen.getByRole("status");

test("no access notice, no banner, and the region is there already", () => {
  show();
  expect(screen.queryByText(/Your role/)).toBeNull();
  expect(region().textContent).toBe("");
});

test("a role change shows the new role, read out by the region already there", async () => {
  show();
  const before = region();
  session.accessNotice = { role: "Author" };
  flushSync();
  expect(screen.getByText(/Your role is now Author\./)).toBeTruthy();
  await vi.waitFor(() => expect(region().textContent).toContain("Your role is now Author."));
  expect(region()).toBe(before);
  // Dismiss sits beside the region, not in it.
  expect(region().contains(screen.getByRole("button", { name: "Dismiss" }))).toBe(false);
});

test("an abilities change says what the role can do has changed", async () => {
  session.accessNotice = "abilities";
  show();
  expect(screen.getByText(/What your role can do has changed\./)).toBeTruthy();
  await vi.waitFor(() => expect(said.text).toContain("What your role can do has changed."));
});

test("Dismiss takes the role banner away", async () => {
  session.accessNotice = { role: "Author" };
  show();
  await vi.waitFor(() => expect(region().textContent).toContain("Your role is now Author."));
  screen.getByRole("button", { name: "Dismiss" }).click();
  flushSync();
  expect(session.accessNotice).toBeNull();
  // Gone from the region as well as the screen.
  expect(screen.queryByText(/Your role is now Author\./)).toBeNull();
});
