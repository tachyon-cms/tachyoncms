// @vitest-environment jsdom
// D9, [B5]: someone took the lock from this tab; what was typed since the last save stays.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeAll, beforeEach, expect, test, vi } from "vitest";
import TakenBanner from "./TakenBanner.svelte";
import { locksText } from "./text.ts";

beforeAll(async () => {
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  await locksText();
});
const writeText = vi.fn<(text: string) => Promise<void>>(async () => {});
beforeEach(() => Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true }));
afterEach(() => {
  cleanup();
  writeText.mockClear();
});

const props = (over: object = {}) => ({
  by: { id: "u2", name: "Ana" },
  since: "Dec 25, 2026, 9:00 AM MST",
  mode: "taken" as const,
  onretake: vi.fn(),
  changes: () => "Title: Spring",
  ...over,
});

test("taken names who and since when, as an alert once", async () => {
  render(TakenBanner, props());
  const alert = screen.getByRole("alert");
  expect(alert.textContent).toContain("Ana took over editing. Your changes since Dec 25, 2026, 9:00 AM MST weren't saved.");
  expect(within(alert).getAllByRole("button").map((b) => b.textContent)).toEqual(["Copy my changes", "Take back"]);
  await fireEvent.click(screen.getByRole("button", { name: "Copy my changes" }));
  // Then a plain banner: what it says isn't read out again.
  expect(screen.queryByRole("alert")).toBeNull();
});

test("an unknown holder is Someone; a re-take says they're editing now; your other tab says so", () => {
  render(TakenBanner, props({ by: { id: "", name: null } }));
  expect(screen.getByRole("alert").textContent).toContain("Someone took over editing.");
  cleanup();
  render(TakenBanner, props({ mode: "retake" }));
  expect(screen.getByRole("alert").textContent).toContain("Ana is editing now. Your changes since Dec 25, 2026, 9:00 AM MST weren't saved.");
  cleanup();
  render(TakenBanner, props({ mode: "self", by: { id: "u1", name: "Ann" } }));
  expect(screen.getByRole("alert").textContent).toContain("You took over in another tab.");
});

test("Copy my changes puts label: value lines on the clipboard", async () => {
  render(TakenBanner, props({ changes: () => "Title: Spring\nBody: New words" }));
  await fireEvent.click(screen.getByRole("button", { name: "Copy my changes" }));
  expect(writeText).toHaveBeenCalledWith("Title: Spring\nBody: New words");
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Copied"));
});

test("Take back asks first, with Copy my changes inside, and only then takes back", async () => {
  const onretake = vi.fn();
  render(TakenBanner, props({ onretake }));
  await fireEvent.click(screen.getByRole("button", { name: "Take back" }));
  const dialog = screen.getByRole("dialog", { name: "Taking back replaces your unsaved changes with Ana's last save." });
  expect(onretake).not.toHaveBeenCalled();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Copy my changes" }));
  expect(writeText).toHaveBeenCalledWith("Title: Spring");
  await vi.waitFor(() => expect(within(dialog).getByRole("status").textContent).toBe("Copied"));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(onretake).not.toHaveBeenCalled();
  await fireEvent.click(screen.getByRole("button", { name: "Take back" }));
  await fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Take back" }));
  expect(onretake).toHaveBeenCalledOnce();
});

test("a copy that fails shows the text, focused and selected, to copy by hand (P33)", async () => {
  writeText.mockRejectedValueOnce(new Error("denied"));
  render(TakenBanner, props({ changes: () => "Title: Spring" }));
  await fireEvent.click(screen.getByRole("button", { name: "Copy my changes" }));
  const said = "Couldn't copy. Select and copy the text below.";
  // The focused field's label says it, once: the status line is for "Copied" only.
  const box = (await screen.findByRole("textbox", { name: said })) as HTMLTextAreaElement;
  expect(screen.getByRole("status").textContent).toBe("");
  expect([box.value, box.readOnly, document.activeElement === box]).toEqual(["Title: Spring", true, true]);
  expect([box.selectionStart, box.selectionEnd]).toEqual([0, "Title: Spring".length]);
  // Inside the Take back dialog too.
  writeText.mockRejectedValueOnce(new Error("denied"));
  await fireEvent.click(screen.getByRole("button", { name: "Take back" }));
  const dialog = screen.getByRole("dialog");
  await fireEvent.click(within(dialog).getByRole("button", { name: "Copy my changes" }));
  await vi.waitFor(() => expect((within(dialog).getByRole("textbox", { name: said }) as HTMLTextAreaElement).value).toBe("Title: Spring"));
});

test("the Take back dialog is described by nothing but its sentence: no buttons or pasted text", async () => {
  render(TakenBanner, props());
  await fireEvent.click(screen.getByRole("button", { name: "Take back" }));
  expect(screen.getByRole("dialog").hasAttribute("aria-describedby")).toBe(false);
});

test("a re-take that finds your own other tab says you're editing there", async () => {
  render(TakenBanner, props({ mode: "otherTab", by: { id: "u1", name: "Ann" } }));
  expect(screen.getByRole("alert").textContent).toContain("You're editing this in another tab.");
  await fireEvent.click(screen.getByRole("button", { name: "Take back" }));
  expect(screen.getByRole("dialog", { name: "Taking back replaces your unsaved changes with your other tab's last save." })).toBeTruthy();
});

test("Take back from your own other tab names your other tab (P34)", async () => {
  render(TakenBanner, props({ mode: "self", by: { id: "u1", name: "Ann" } }));
  await fireEvent.click(screen.getByRole("button", { name: "Take back" }));
  expect(screen.getByRole("dialog", { name: "Taking back replaces your unsaved changes with your other tab's last save." })).toBeTruthy();
});
