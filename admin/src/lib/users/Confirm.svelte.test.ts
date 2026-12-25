// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import Confirm from "./Confirm.svelte";

// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};
afterEach(cleanup);

const escape = (dialog: HTMLElement) => {
  const e = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(e);
  return e.defaultPrevented;
};

test("Escape is Cancel, with no [×], and focus goes back to the opener", () => {
  const opener = document.body.appendChild(document.createElement("button"));
  const oncancel = vi.fn();
  const { unmount } = render(Confirm, { title: "Delete it?", action: "Delete", busy: false, opener, onconfirm: vi.fn(), oncancel });
  expect(within(screen.getByRole("dialog")).getAllByRole("button").map((b) => b.textContent)).toEqual(["Cancel", "Delete"]);
  expect(escape(screen.getByRole("dialog"))).toBe(true);
  expect(oncancel).toHaveBeenCalledTimes(1);
  unmount();
  expect(document.activeElement).toBe(opener);
  opener.remove();
});

test("while the action runs Escape does nothing, as Cancel is disabled", () => {
  const oncancel = vi.fn();
  render(Confirm, { title: "Delete it?", action: "Delete", busy: true, onconfirm: vi.fn(), oncancel });
  expect(escape(screen.getByRole("dialog"))).toBe(true);
  expect(oncancel).not.toHaveBeenCalled();
  expect(screen.getByRole("dialog")).toBeTruthy();
});
