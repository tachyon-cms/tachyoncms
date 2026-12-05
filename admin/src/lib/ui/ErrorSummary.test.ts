// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import ErrorSummary from "./ErrorSummary.svelte";

afterEach(cleanup);

test("the summary counts what to fix and links each item it can to its field", async () => {
  const onreveal = vi.fn();
  const items = [
    { label: "Title", message: "is required", target: "title" },
    { label: "Needed", message: "is required" },
    { label: "", message: "a field you can't see needs fixing; ask someone who can see it" },
  ];
  render(ErrorSummary, { props: { items, onreveal } });
  expect(screen.getByRole("heading").textContent).toBe("There are 3 things to fix:");
  expect(screen.getAllByRole("listitem").map((li) => li.textContent)).toEqual([
    "Title: is required",
    "Needed: is required",
    "a field you can't see needs fixing; ask someone who can see it",
  ]);
  expect(screen.getAllByRole("link")).toHaveLength(1);
  await fireEvent.click(screen.getByRole("link", { name: "Title: is required" }));
  expect(onreveal).toHaveBeenCalledWith("title");
});
