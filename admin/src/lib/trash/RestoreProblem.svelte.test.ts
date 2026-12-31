// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import RestoreProblem, { refusals } from "./RestoreProblem.svelte";

// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};
afterEach(cleanup);

const fields: Field[] = [
  { name: "title", type: "text" },
  { name: "slug", type: "text" },
];
const props = (over: Record<string, unknown> = {}) => ({ title: "Spring sale", refusals: [], missingLink: false, onclose: vi.fn(), ...over });

test("RestoreProblem tags copies and keeps the server's words", () => {
  const rows = refusals(
    fields,
    [
      { path: "slug", message: "the published copy: must be unique" },
      { path: "title", message: "the draft: is required" },
      { path: "gone.0.x", message: "something new" },
    ],
    [],
  );
  render(RestoreProblem, props({ refusals: rows }));
  const dialog = screen.getByRole("dialog", { name: "Spring sale" });
  const items = within(dialog).getAllByRole("listitem");
  expect(items.map((li) => li.textContent?.replace(/\s+/g, " ").trim())).toEqual(["Slug Published must be unique", "Title Draft is required", "gone.0.x something new"]);
  expect(within(items[0]).getByText("Published").className).toContain("tag");
  expect(within(items[0]).getByText("must be unique")).toBeTruthy();
  expect(dialog.textContent).not.toContain("the published copy:");
  // A path it can't name shows as the path itself, set as code.
  expect(within(items[2]).getByText("gone.0.x").tagName).toBe("CODE");
});

test("a missing link adds the line and no fix", () => {
  render(RestoreProblem, props({ missingLink: true, refusals: refusals(fields, [{ path: "title", message: "links to a document that isn't there" }], []) }));
  expect(screen.getByText("A document it links to has been deleted. Restore that first, or remove the link after restoring.")).toBeTruthy();
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Close"]);
});

test("without onopen there is no Open read only", async () => {
  const onclose = vi.fn();
  render(RestoreProblem, props({ onclose }));
  expect(screen.queryByRole("button", { name: "Open read only" })).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  expect(onclose).toHaveBeenCalled();
  cleanup();
  const onopen = vi.fn();
  render(RestoreProblem, props({ onopen }));
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Open read only", "Close"]);
  await fireEvent.click(screen.getByRole("button", { name: "Open read only" }));
  expect(onopen).toHaveBeenCalled();
});

test("Escape closes it, and focus goes back to the opener", async () => {
  const opener = document.body.appendChild(document.createElement("button"));
  const onclose = vi.fn();
  const { unmount } = render(RestoreProblem, props({ onclose, opener }));
  const dialog = screen.getByRole("dialog");
  // Close is its own way out, so there's no [×] beside it.
  expect(within(dialog).getAllByRole("button")).toHaveLength(1);
  const e = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(e);
  expect(onclose).toHaveBeenCalled();
  unmount();
  expect(document.activeElement).toBe(opener);
  opener.remove();
});

test("it's described by its reasons only when it has some", () => {
  render(RestoreProblem, props());
  expect(screen.getByRole("dialog").hasAttribute("aria-describedby")).toBe(false);
  cleanup();
  render(RestoreProblem, props({ missingLink: true }));
  const id = screen.getByRole("dialog").getAttribute("aria-describedby")!;
  expect(document.getElementById(id)?.textContent).toContain("A document it links to has been deleted.");
});
