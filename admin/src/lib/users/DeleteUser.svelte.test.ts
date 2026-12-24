// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import text from "#lib/i18n/users.json";
import { addText } from "#lib/i18n/t.ts";
import DeleteUser from "./DeleteUser.svelte";

addText(text);
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => new Response(null, { status: 204 })),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test("a bulk delete says it started once, shows its progress without a live region, and hands over one summary", async () => {
  const ondone = vi.fn();
  const users = Array.from({ length: 100 }, (_, i) => ({ id: `u${i}`, name: `User ${i}`, email: "" }));
  render(DeleteUser, { props: { users, ondone, oncancel: vi.fn() } });
  const dialog = screen.getByRole("dialog", { name: "Delete 100 users?" });
  const status = within(dialog).getByRole("status");
  expect(status.textContent).toBe("");
  const said: string[] = [];
  new MutationObserver(() => said.push(status.textContent ?? "")).observe(status, { childList: true, characterData: true, subtree: true });
  const seen = new Set<string>();
  const bars: { label: string | null; live: boolean }[] = [];
  // Every step's visible progress, read off the progress bar as the deletes run.
  const watch = new MutationObserver(() => {
    const bar = dialog.querySelector("progress");
    if (!bar) return;
    seen.add(bar.getAttribute("value") ?? "");
    bars.push({ label: bar.getAttribute("aria-label"), live: !!bar.closest("[aria-live], [role=status]") });
  });
  watch.observe(dialog, { attributes: true, childList: true, subtree: true });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Delete permanently" }));
  await waitFor(() => expect(ondone).toHaveBeenCalledTimes(1));
  watch.disconnect();
  expect(ondone.mock.calls[0][0].done).toHaveLength(100);
  // One sentence for 100 deletes: the list's summary says how it ended.
  expect([...new Set(said.filter(Boolean))]).toEqual(["Deleting 100 users…"]);
  expect(seen.size).toBeGreaterThan(10);
  expect(bars.length).toBeGreaterThan(0);
  expect(bars.every((b) => b.label === "Progress" && !b.live)).toBe(true);
});
