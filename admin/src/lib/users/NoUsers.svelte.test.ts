// @vitest-environment jsdom
import { render, screen } from "@testing-library/svelte";
import { expect, test, vi } from "vitest";
import NoUsers from "./NoUsers.svelte";

vi.mock("#lib/users/users.ts", () => ({ usersText: () => Promise.reject(new TypeError("Failed to fetch dynamically imported module")) }));

test("text that fails to load leaves the heading and says why, not a blank page", async () => {
  render(NoUsers);
  expect(screen.getByRole("heading", { level: 1, name: "Users" })).toBeTruthy();
  expect((await screen.findByRole("alert")).textContent).toContain("The server didn't answer. Check your connection, then try again.");
  expect(screen.getByRole("link", { name: "Dashboard" }).getAttribute("href")).toBe("/admin/");
});
