// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import LockedDialog from "./LockedDialog.svelte";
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
afterEach(cleanup);

const minutesAgo = (n: number) => new Date(Date.now() - n * 60_000).toISOString();
const props = (over: object = {}) => ({
  by: { id: "u2", name: "Ana" },
  lastActive: minutesAgo(3),
  self: false,
  label: "article",
  onback: vi.fn(),
  onview: vi.fn(),
  ontake: vi.fn(),
  ...over,
});

test("someone else: who and when, then Go back, View only and Take over, heading focused", () => {
  const p = props();
  render(LockedDialog, { props: p });
  const dialog = screen.getByRole("dialog", { name: "Ana is editing this article." });
  expect(dialog.textContent).toContain("Ana is editing this article.");
  expect(dialog.textContent).toContain("Last active 3m ago.");
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Go back", "View only", "Take over"]);
  expect(document.activeElement).toBe(screen.getByRole("heading"));
});

test("each button calls its own", async () => {
  const p = props();
  render(LockedDialog, { props: p });
  await fireEvent.click(screen.getByRole("button", { name: "Go back" }));
  await fireEvent.click(screen.getByRole("button", { name: "View only" }));
  await fireEvent.click(screen.getByRole("button", { name: "Take over" }));
  expect([p.onback, p.onview, p.ontake].map((f) => f.mock.calls.length)).toEqual([1, 1, 1]);
});

test("a withheld name reads Someone", () => {
  render(LockedDialog, { props: props({ by: { id: "u2", name: null } }) });
  expect(screen.getByRole("dialog", { name: "Someone is editing this article." })).toBeTruthy();
});

test("a global is named with its label as it is (P35)", () => {
  render(LockedDialog, { props: props({ label: "Site Settings", global: true }) });
  expect(screen.getByRole("dialog", { name: "Ana is editing Site Settings." })).toBeTruthy();
});

test("your other tab: Edit here takes over, and View only", async () => {
  const p = props({ by: { id: "u1", name: "Ann" }, self: true });
  render(LockedDialog, { props: p });
  expect(screen.getByRole("dialog", { name: "You're editing this in another tab." })).toBeTruthy();
  expect(screen.queryByText(/Last active/)).toBeNull();
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Edit here", "View only"]);
  await fireEvent.click(screen.getByRole("button", { name: "Edit here" }));
  expect(p.ontake).toHaveBeenCalledOnce();
});

test("Escape is View only, which loses nothing", async () => {
  const p = props();
  render(LockedDialog, { props: p });
  await fireEvent(screen.getByRole("dialog"), new Event("cancel", { cancelable: true }));
  expect(p.onview).toHaveBeenCalledOnce();
});
