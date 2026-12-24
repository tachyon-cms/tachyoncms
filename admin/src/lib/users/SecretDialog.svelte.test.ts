// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import text from "#lib/i18n/account.json";
import { addText } from "#lib/i18n/t.ts";
import SecretDialog from "./SecretDialog.svelte";

addText(text);
// Made up here and never printed: assertions compare it, they don't show it.
const SECRET = "tcy_testkey1_notarealsecretvalue";
const writeText = vi.fn<(s: string) => Promise<void>>();

beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  writeText.mockReset().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
});
afterEach(cleanup);

/** Escape, as a browser sends it: true when the dialog refused it. */
const escape = (dialog: HTMLElement) => {
  const e = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(e);
  return e.defaultPrevented;
};
const open = () => {
  const onclose = vi.fn();
  render(SecretDialog, { props: { secret: SECRET, onclose } });
  return { onclose, dialog: screen.getByRole("dialog", { name: "Copy your new key" }) };
};

test("the secret dialog can't close before Copy or I've copied it", async () => {
  const { onclose, dialog } = open();
  const input = within(dialog).getByRole("textbox", { name: "Your new key" }) as HTMLInputElement;
  expect(input.readOnly).toBe(true);
  expect(input.value === SECRET).toBe(true);
  // The warning is words, read with the title.
  expect(within(dialog).getByText(/This is the only time you'll see it\./).id).toBe(dialog.getAttribute("aria-describedby"));
  // Before: no [×], and Escape is refused.
  expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
  expect(escape(dialog)).toBe(true);
  expect(onclose).not.toHaveBeenCalled();

  await fireEvent.click(within(dialog).getByRole("button", { name: "Copy" }));
  expect(writeText).toHaveBeenCalledTimes(1);
  expect(writeText.mock.calls[0]![0] === SECRET).toBe(true);
  await waitFor(() => expect(within(dialog).getByRole("status").textContent).toBe("Copied"));
  // After: both close it.
  escape(dialog);
  expect(onclose).toHaveBeenCalledTimes(1);
  await fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
  expect(onclose).toHaveBeenCalledTimes(2);
});

test("I've copied it closes the dialog", async () => {
  const { onclose, dialog } = open();
  await fireEvent.click(within(dialog).getByRole("button", { name: "I've copied it" }));
  expect(onclose).toHaveBeenCalledTimes(1);
});

test("a refused copy says so in words, keeps the key selectable and the dialog shut to Escape", async () => {
  writeText.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
  const { onclose, dialog } = open();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Copy" }));
  const why = await within(dialog).findByText("Your browser didn't allow the copy. The key is selected in the box: copy it with Ctrl+C (⌘C on a Mac).");
  const input = within(dialog).getByRole("textbox", { name: "Your new key" }) as HTMLInputElement;
  // Focus is back on the key, which names why with its description.
  await waitFor(() => expect(document.activeElement).toBe(input));
  expect(input.getAttribute("aria-describedby")).toBe(why.id);
  expect(input.value === SECRET).toBe(true);
  expect(within(dialog).getByRole("status").textContent).toBe("");
  expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
  expect(escape(dialog)).toBe(true);
  expect(onclose).not.toHaveBeenCalled();
});

test("the key is focused and all selected on open, and stays so after Safari's late clear and the focusing click", async () => {
  const { dialog } = open();
  const input = within(dialog).getByRole("textbox", { name: "Your new key" }) as HTMLInputElement;
  const all = () => input.selectionStart === 0 && input.selectionEnd === input.value.length;
  await waitFor(() => expect(document.activeElement).toBe(input));
  expect(all()).toBe(true);
  input.blur();
  input.focus();
  input.setSelectionRange(0, 0); // what Safari does after the focus handler
  await new Promise((r) => requestAnimationFrame(r));
  expect(all()).toBe(true);
  // The mouseup that focused it doesn't clear the selection; a later one may place the caret.
  const up = () => input.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, cancelable: true }));
  expect(up()).toBe(false);
  expect(up()).toBe(true);
});
