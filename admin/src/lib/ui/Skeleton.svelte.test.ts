// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test } from "vitest";
import Skeleton from "./Skeleton.svelte";

afterEach(cleanup);

test("a loading section is busy, says what loads in words, and hides its grey rows (D20)", () => {
  const { container } = render(Skeleton, { props: { label: "Loading roles…", rows: 4 } });
  const box = container.querySelector("[aria-busy]")!;
  expect(box.getAttribute("aria-busy")).toBe("true");
  expect(screen.getByText("Loading roles…")).toBeTruthy();
  const bars = box.querySelectorAll(".skeleton-bar");
  expect(bars).toHaveLength(4);
  for (const b of bars) expect(b.closest("[aria-hidden=true]")).toBeTruthy();
});
