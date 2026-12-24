// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { createRawSnippet, flushSync } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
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

test("no access notice, no banner", () => {
  show();
  expect(screen.queryByRole("status")).toBeNull();
});

test("a role change shows the new role in the banner", () => {
  show();
  session.accessNotice = { role: "Author" };
  flushSync();
  expect(screen.getByRole("status").textContent).toContain("Your role is now Author.");
});

test("an abilities change says what the role can do has changed", () => {
  session.accessNotice = "abilities";
  show();
  expect(screen.getByRole("status").textContent).toContain("What your role can do has changed.");
});

test("Dismiss takes the role banner away", async () => {
  session.accessNotice = { role: "Author" };
  show();
  screen.getByRole("button", { name: "Dismiss" }).click();
  flushSync();
  expect(session.accessNotice).toBeNull();
  expect(screen.queryByRole("status")).toBeNull();
});
