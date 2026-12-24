// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import text from "#lib/i18n/users.json";
import { addText } from "#lib/i18n/t.ts";
import DeleteUser from "./DeleteUser.svelte";

addText(text);
// Each DELETE waits here until the test answers it.
const answers: (() => void)[] = [];
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  answers.length = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(() => new Promise<Response>((done) => answers.push(() => done(new Response(null, { status: 204 }))))),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

test("a bulk delete's progress is said in a polite status, once per step", async () => {
  const ondone = vi.fn();
  const users = ["a", "b"].map((id) => ({ id, name: `User ${id}`, email: "" }));
  render(DeleteUser, { props: { users, ondone, oncancel: vi.fn() } });
  const dialog = screen.getByRole("dialog", { name: "Delete 2 users?" });
  const status = within(dialog).getByRole("status");
  expect(status.textContent).toBe("");
  await fireEvent.click(within(dialog).getByRole("button", { name: "Delete permanently" }));
  await waitFor(() => expect(status.textContent).toBe("Deleting 0 of 2…"));
  answers.shift()!();
  await waitFor(() => expect(status.textContent).toBe("Deleting 1 of 2…"));
  answers.shift()!();
  await waitFor(() => expect(ondone).toHaveBeenCalled());
});
