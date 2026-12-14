// @vitest-environment jsdom
import { render, screen, within } from "@testing-library/svelte";
import { expect, test, vi } from "vitest";
import Sidebar from "./Sidebar.svelte";

vi.mock("$app/navigation", () => ({ afterNavigate: vi.fn() }));
vi.mock("$app/state", () => ({ page: { url: new URL("https://cms.test/admin/") } }));
vi.stubGlobal("matchMedia", () => ({ addEventListener() {}, removeEventListener() {} }));

test("an empty-string group draws no heading and doesn't join the top group", () => {
  render(Sidebar, {
    items: [
      { href: "/admin/collections/posts/", label: "Posts", icon: "collection", group: null },
      { href: "/admin/globals/site/", label: "Site", icon: "settings", group: "Settings" },
      { href: "/admin/content-types/", label: "Content types", icon: "blocks", group: "" },
    ],
  });
  // A closed popover is hidden from the accessibility tree.
  const nav = screen.getByRole("navigation", { hidden: true });
  expect(within(nav).getAllByRole("heading", { hidden: true }).map((h) => h.textContent)).toEqual(["Settings"]);
  const lists = within(nav).getAllByRole("list", { hidden: true });
  // Dashboard, the top group, Settings, then the last section of its own.
  expect(lists.map((l) => within(l).getAllByRole("link", { hidden: true }).map((a) => a.textContent))).toEqual([
    ["Dashboard"],
    ["Posts"],
    ["Site"],
    ["Content types"],
  ]);
});
