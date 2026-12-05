// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import PublishBox from "./PublishBox.svelte";

afterEach(cleanup);

const base = { mode: "edit" as const, label: "page", saving: false, disabled: false, status: "", mayTrash: true, ontrash: () => {} };

test("read-only from S5 replaces the publish box", () => {
  render(PublishBox, { props: { ...base, readOnly: true } });
  expect(screen.getByText("You can view this page but not change it.")).toBeTruthy();
  expect(screen.queryByRole("button")).toBeNull();
});

test("create offers Create, edit offers Save and Move to Trash", async () => {
  const { unmount } = render(PublishBox, { props: { ...base, mode: "create", mayTrash: false } });
  expect(screen.getAllByRole("button").map((b) => b.textContent?.trim())).toEqual(["Create"]);
  unmount();
  const ontrash = vi.fn();
  render(PublishBox, { props: { ...base, ontrash } });
  expect(screen.getAllByRole("button").map((b) => b.textContent?.trim())).toEqual(["Save", "Move to Trash"]);
  await fireEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
  expect(ontrash).toHaveBeenCalledOnce();
});

test("an error toast shows the requestId", () => {
  render(PublishBox, { props: { ...base, problem: { text: "Couldn't save.", requestId: "req-42" } } });
  const alert = screen.getByRole("alert");
  expect(alert.textContent).toContain("Couldn't save.");
  expect(alert.textContent).toContain("Request ID: req-42");
});

test("Last saved reads relative time", () => {
  vi.useFakeTimers({ now: Date.parse("2026-12-05T10:05:00Z") });
  try {
    render(PublishBox, { props: { ...base, updatedAt: "2026-12-05T10:00:00Z" } });
    expect(screen.getByText("Last saved 5m ago")).toBeTruthy();
  } finally {
    vi.useRealTimers();
  }
});

test("update without delete hides Move to Trash", () => {
  render(PublishBox, { props: { ...base, mayTrash: false } });
  expect(screen.getAllByRole("button").map((b) => b.textContent?.trim())).toEqual(["Save"]);
});

test("a global's read-only line names it as written", () => {
  render(PublishBox, { props: { ...base, label: "Settings", global: true, readOnly: true } });
  expect(screen.getByText("You can view Settings but not change it.")).toBeTruthy();
});

test("Last saved reads just now right after a save", () => {
  render(PublishBox, { props: { ...base, updatedAt: new Date().toISOString() } });
  expect(screen.getByText("Last saved just now")).toBeTruthy();
});
