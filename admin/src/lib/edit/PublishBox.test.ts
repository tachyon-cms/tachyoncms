// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import PublishBox from "./PublishBox.svelte";
import type { PublishState } from "./state.ts";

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

// D15 with drafts: what each state shows, with and without `publish`.
const shown = () => screen.getAllByRole("button").map((b) => b.getAttribute("aria-label") ?? b.textContent?.trim());
const drafted = (state: PublishState, publish: boolean, extra: Record<string, unknown> = {}) => ({
  ...base,
  mayTrash: false,
  drafts: { state, mayPublish: publish, schedule: null, onpublish: () => {}, onunpublish: () => {}, onschedule: () => {}, oncancelschedule: () => {}, ...extra },
});
const at = "2030-12-06T09:00:00Z";
const D15_BOX: [PublishState, boolean, string[], string][] = [
  ["new", true, ["Save draft", "Publish"], ""],
  ["draft", true, ["Save draft", "Edit publish time", "Publish"], "Status: Draft"],
  ["published", true, ["Save draft", "Unpublish", "Update"], "Status: Published"],
  ["changed", true, ["Save draft", "Unpublish", "Publish changes"], "Status: Published, with unpublished changes"],
  ["scheduled", true, ["Save draft", "Edit publish time", "Cancel the schedule", "Publish now"], "Status: Scheduled"],
  ["new", false, ["Save draft"], ""],
  ["draft", false, ["Save draft"], "Status: Draft"],
  ["published", false, ["Save draft"], "Status: Published"],
  ["changed", false, ["Save draft"], "Status: Published, with unpublished changes"],
  ["scheduled", false, ["Save draft"], "Status: Scheduled"],
];

test.each(D15_BOX)("%s with publish %s shows %o", (state, publish, expected, line) => {
  render(PublishBox, { props: drafted(state, publish, state === "scheduled" ? { schedule: { publishAt: at, unpublishAt: null } } : {}) });
  expect(shown()).toEqual(expected);
  const lines = [...document.querySelectorAll("p")].map((p) => p.textContent?.replace(/\s+/g, " ").trim());
  if (line) expect(lines).toContain(line);
  else expect(lines.some((l) => l?.startsWith("Status:"))).toBe(false);
});

test("Update is disabled until a change; Publish isn't", () => {
  const { unmount } = render(PublishBox, { props: { ...drafted("published", true), disabled: true } });
  expect((screen.getByRole("button", { name: "Update" }) as HTMLButtonElement).disabled).toBe(true);
  unmount();
  render(PublishBox, { props: { ...drafted("draft", true), disabled: true } });
  expect((screen.getByRole("button", { name: "Publish" }) as HTMLButtonElement).disabled).toBe(false);
});

test("a future time turns Publish into Schedule and sends it as UTC", async () => {
  const onschedule = vi.fn();
  render(PublishBox, { props: { ...drafted("draft", true, { onschedule }), timeZone: "Pacific/Auckland" } });
  const line = () => screen.getByText("Publish:", { exact: false }).textContent?.replace(/\s+/g, " ").trim();
  expect(line()).toBe("Publish: Immediately Edit");
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  expect(screen.getAllByText("Pacific/Auckland").length).toBeGreaterThan(0);
  const [date, time] = [screen.getAllByLabelText("Date")[0], screen.getAllByLabelText("Time")[0]];
  await fireEvent.input(date, { target: { value: "2030-12-06" } });
  await fireEvent.input(time, { target: { value: "09:00" } });
  expect(line()).toMatch(/^Publish: Dec 6, 2030, 9:00\sAM Edit$/);
  await fireEvent.click(screen.getByRole("button", { name: "Schedule" }));
  // 09:00 in Auckland in December (NZDT, +13) is 20:00 the day before in UTC.
  expect(onschedule).toHaveBeenCalledWith("2030-12-05T20:00:00.000Z", null);
});

test("scheduled reads its time, and saves since then wait", () => {
  render(PublishBox, {
    props: { ...drafted("scheduled", true, { schedule: { publishAt: at, unpublishAt: null }, waiting: true }), timeZone: "UTC" },
  });
  expect(screen.getByText(/^Scheduled for Dec 6, 2030, 9:00\s?AM$/)).toBeTruthy();
  expect(screen.getByText("Changes since scheduling will wait for the next publish.")).toBeTruthy();
});

test("Unpublish and Cancel call back", async () => {
  const [onunpublish, oncancelschedule] = [vi.fn(), vi.fn()];
  const { unmount } = render(PublishBox, { props: drafted("published", true, { onunpublish }) });
  await fireEvent.click(screen.getByRole("button", { name: "Unpublish" }));
  expect(onunpublish).toHaveBeenCalledOnce();
  unmount();
  render(PublishBox, { props: drafted("scheduled", true, { oncancelschedule, schedule: { publishAt: at, unpublishAt: null } }) });
  await fireEvent.click(screen.getByRole("button", { name: "Cancel the schedule" }));
  expect(oncancelschedule).toHaveBeenCalledOnce();
});
