// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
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
  ["new", true, ["Save draft", "Publish"], "Status: Draft"],
  ["draft", true, ["Save draft", "Edit publish time", "Publish"], "Status: Draft"],
  ["published", true, ["Save draft", "Unpublish", "Update"], "Status: Published"],
  ["changed", true, ["Save draft", "Unpublish", "Publish changes"], "Status: Published, with unpublished changes"],
  ["scheduled", true, ["Save draft", "Edit publish time", "Cancel the schedule", "Publish now"], "Status: Scheduled"],
  ["new", false, ["Save draft"], "Status: Draft"],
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

test("a new document's first autosave leaves Publish where it was pressed", async () => {
  const lines = () => [...document.querySelectorAll(".lines p")].map((p) => p.textContent?.replace(/\s+/g, " ").trim());
  const publish = () => screen.getByRole("button", { name: "Publish" });
  const { rerender } = render(PublishBox, { props: drafted("new", true, { auto: { kind: "saving" } }) });
  expect(lines()).toEqual(["Status: Draft", "Publish: Immediately", "Saving…"]);
  // Only text changes above the buttons; what the autosave says comes after them.
  await rerender(drafted("draft", true, { auto: { kind: "saved", at: new Date().toISOString() } }));
  expect(lines().slice(0, 2)).toEqual(["Status: Draft", "Publish: Immediately Edit"]);
  const said = screen.getByText(/\(autosaved\)$/);
  expect(publish().compareDocumentPosition(said) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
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
  expect(line()).toMatch(/^Publish: Dec 6, 2030, 9:00\sAM GMT\+13 Edit$/);
  await fireEvent.click(screen.getByRole("button", { name: "Schedule" }));
  // 09:00 in Auckland in December (NZDT, +13) is 20:00 the day before in UTC.
  expect(onschedule).toHaveBeenCalledWith("2030-12-05T20:00:00.000Z", null);
});

test("scheduled reads its time, and saves since then wait", () => {
  render(PublishBox, {
    props: { ...drafted("scheduled", true, { schedule: { publishAt: at, unpublishAt: null }, waiting: true }), timeZone: "UTC" },
  });
  expect(screen.getByText(/^Scheduled for Dec 6, 2030, 9:00\s?AM UTC$/)).toBeTruthy();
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

const statusP = () => [...document.querySelectorAll("p")].find((p) => p.textContent?.trim().startsWith("Status:"));
const pick = async (group: string | RegExp, date: string, time: string) => {
  const g = screen.getByRole("group", { name: group });
  await fireEvent.input(g.querySelector('input[type="date"]')!, { target: { value: date } });
  await fireEvent.input(g.querySelector('input[type="time"]')!, { target: { value: time } });
};

test("after Unpublish or Cancel, focus goes to the status line", async () => {
  const { unmount } = render(PublishBox, { props: drafted("published", true, { onunpublish: async () => true }) });
  await fireEvent.click(screen.getByRole("button", { name: "Unpublish" }));
  await waitFor(() => expect(document.activeElement).toBe(statusP()));
  unmount();
  render(PublishBox, { props: drafted("scheduled", true, { schedule: { publishAt: at, unpublishAt: null }, oncancelschedule: async () => true }) });
  await fireEvent.click(screen.getByRole("button", { name: "Cancel the schedule" }));
  await waitFor(() => expect(document.activeElement).toBe(statusP()));
});

test("after Close or a schedule, focus goes back to Edit publish time", async () => {
  render(PublishBox, { props: { ...drafted("draft", true, { onschedule: async () => true }), timeZone: "UTC" } });
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Edit publish time" })));
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  await pick("Publish on", "2030-12-06", "09:00");
  await fireEvent.click(screen.getByRole("button", { name: "Schedule" }));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Edit publish time" })));
});

test("a past time, or a time without a date, blocks publishing until fixed", async () => {
  render(PublishBox, { props: { ...drafted("draft", true), timeZone: "UTC" } });
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  await pick("Publish on", "2001-01-01", "09:00");
  expect(screen.getByText("Publish on must be in the future")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Publish" }) as HTMLButtonElement).disabled).toBe(true);
  await pick("Publish on", "", "09:00");
  expect(screen.getByText("Publish on needs a date too")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Publish" }) as HTMLButtonElement).disabled).toBe(true);
  await pick("Publish on", "", "");
  expect((screen.getByRole("button", { name: "Publish" }) as HTMLButtonElement).disabled).toBe(false);
});

test("an unpublish time must come after the publish time", async () => {
  render(PublishBox, { props: { ...drafted("draft", true), timeZone: "UTC" } });
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  await pick("Publish on", "2030-12-06", "09:00");
  await pick(/^Unpublish on\s\(optional\)$/, "2030-12-06", "09:00");
  expect(screen.getByText("Unpublish on must be after the publish time")).toBeTruthy();
  expect((screen.getByRole("button", { name: "Schedule" }) as HTMLButtonElement).disabled).toBe(true);
  await pick(/^Unpublish on\s\(optional\)$/, "2030-12-07", "09:00");
  expect(screen.queryByText("Unpublish on must be after the publish time")).toBeNull();
  expect((screen.getByRole("button", { name: "Schedule" }) as HTMLButtonElement).disabled).toBe(false);
});

test("an unpublish time alone goes with the publish", async () => {
  const onpublish = vi.fn();
  render(PublishBox, { props: { ...drafted("draft", true, { onpublish }), timeZone: "UTC" } });
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  await pick(/^Unpublish on\s\(optional\)$/, "2030-12-07", "09:00");
  await fireEvent.click(screen.getByRole("button", { name: "Publish" }));
  expect(onpublish).toHaveBeenCalledWith("2030-12-07T09:00:00.000Z");
});

test("the schedule lines name the zone", () => {
  render(PublishBox, {
    props: { ...drafted("scheduled", true, { schedule: { publishAt: at, unpublishAt: "2030-12-07T09:00:00Z" } }), timeZone: "Pacific/Auckland" },
  });
  expect(screen.getByText(/^Scheduled for Dec 6, 2030,? (at )?10:00\sPM GMT\+13$/)).toBeTruthy();
  expect(screen.getByText(/^Unpublish on Dec 7, 2030,? (at )?10:00\sPM GMT\+13$/)).toBeTruthy();
});

test("a scheduled republish keeps Unpublish and says what's live", () => {
  render(PublishBox, { props: drafted("scheduled", true, { schedule: { publishAt: at, unpublishAt: null }, live: "changed" }) });
  expect(shown()).toEqual(["Save draft", "Edit publish time", "Cancel the schedule", "Unpublish", "Publish now"]);
  expect(statusP()?.textContent?.replace(/\s+/g, " ").trim()).toBe("Status: Published, with unpublished changes");
  expect(screen.getByText(/^Scheduled for /)).toBeTruthy();
});

test("a live post with an update scheduled reads Published beside its time, not Scheduled", () => {
  render(PublishBox, { props: drafted("scheduled", true, { schedule: { publishAt: at, unpublishAt: null }, live: "published" }) });
  expect(statusP()?.textContent?.replace(/\s+/g, " ").trim()).toBe("Status: Published");
  expect(screen.getByText(/^Scheduled for /)).toBeTruthy();
});

test("a schedule that couldn't be read says so", () => {
  render(PublishBox, { props: drafted("draft", true, { unknown: true }) });
  expect(screen.getByText("Couldn't check the schedule; reload to see it.")).toBeTruthy();
});

test("a past time is said once it's whole, or on leaving it, not while it's typed", async () => {
  render(PublishBox, { props: { ...drafted("draft", true), timeZone: "UTC" } });
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  const g = screen.getByRole("group", { name: "Publish on" });
  await fireEvent.input(g.querySelector('input[type="date"]')!, { target: { value: "2001-01-01" } });
  expect(screen.queryByText("Publish on must be in the future")).toBeNull();
  // From the date to the time is still inside the pair.
  await fireEvent.focusOut(g.querySelector('input[type="date"]')!, { relatedTarget: g.querySelector('input[type="time"]') });
  expect(screen.queryByText("Publish on must be in the future")).toBeNull();
  await fireEvent.focusOut(g.querySelector('input[type="time"]')!, { relatedTarget: document.body });
  expect(screen.getByText("Publish on must be in the future")).toBeTruthy();
});

test("a stored time that has passed says why Schedule waits, as the picker opens", async () => {
  render(PublishBox, { props: { ...drafted("scheduled", true, { schedule: { publishAt: "2001-01-01T09:00:00Z", unpublishAt: null } }), timeZone: "UTC" } });
  await fireEvent.click(screen.getByRole("button", { name: "Edit publish time" }));
  expect(screen.getByText("Publish on must be in the future")).toBeTruthy();
});

test("after Publish on a saved draft, focus goes to the status line, not the page", async () => {
  const { rerender } = render(PublishBox, { props: drafted("draft", true, { onpublish: async () => true }) });
  const publish = screen.getByRole("button", { name: "Publish" });
  publish.focus();
  await fireEvent.click(publish);
  // The parent then marks it published with nothing to update: the same button, now disabled.
  await rerender({ ...drafted("published", true, { onpublish: async () => true }), disabled: true });
  await waitFor(() => expect(document.activeElement).toBe(statusP()));
});

test("a save that dropped focus with its disabled button gives it to the box's heading", async () => {
  const { rerender } = render(PublishBox, { props: base });
  const save = screen.getByRole("button", { name: "Save" });
  save.focus();
  await rerender({ ...base, saving: true, disabled: true });
  save.blur();
  await rerender({ ...base, saving: false, disabled: true });
  expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Publish" }));
});

test("a save leaves focus alone when you've moved it", async () => {
  const { rerender } = render(PublishBox, { props: base });
  await rerender({ ...base, saving: true, disabled: true });
  // Typing in a field while it saves, say.
  const field = document.body.appendChild(document.createElement("input"));
  field.focus();
  await rerender({ ...base, saving: false, disabled: true });
  expect(document.activeElement).toBe(field);
  field.remove();
});

test("with drafts, a Save draft that dropped focus gives it to the status line", async () => {
  const props = drafted("draft", true);
  const { rerender } = render(PublishBox, { props });
  const save = screen.getByRole("button", { name: "Save draft" });
  save.focus();
  await rerender({ ...props, saving: true, disabled: true });
  save.blur();
  await rerender({ ...props, saving: false, disabled: true });
  expect(document.activeElement).toBe(screen.getByText("Status:", { exact: false }).closest("p"));
});

const rev = (count: number | null) => ({ revisions: { count, href: "/admin/collections/posts/a1/history/" as never } });

test.each([
  ["without drafts", {}],
  ["with drafts", { drafts: { state: "draft" as const, mayPublish: true, schedule: null, onpublish: () => {}, onunpublish: () => {}, onschedule: () => {}, oncancelschedule: () => {} } }],
])("Revisions: 12 Browse links to the history, %s", (_, extra) => {
  render(PublishBox, { props: { ...base, ...extra, ...rev(12) } });
  expect(screen.getByText("Revisions: 12")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Browse revisions" }).getAttribute("href")).toBe("/admin/collections/posts/a1/history/");
});

test("Revisions without a count while it loads", () => {
  render(PublishBox, { props: { ...base, ...rev(null) } });
  expect(screen.getByText("Revisions")).toBeTruthy();
  expect(screen.queryByText(/Revisions:/)).toBeNull();
  expect(screen.getByRole("link", { name: "Browse revisions" })).toBeTruthy();
});

test("no revisions prop: no line", () => {
  render(PublishBox, { props: base });
  expect(screen.queryByRole("link", { name: "Browse revisions" })).toBeNull();
});

test.each([
  ["without drafts", {}],
  ["with drafts", { drafts: { state: "draft" as const, mayPublish: true, schedule: null, onpublish: () => {}, onunpublish: () => {}, onschedule: () => {}, oncancelschedule: () => {} } }],
])("every button comes before the Revisions line, so its count arriving can't move them, %s", (_, extra) => {
  render(PublishBox, { props: { ...base, ...extra, ...rev(12) } });
  const line = screen.getByRole("link", { name: "Browse revisions" });
  for (const b of screen.getAllByRole("button")) expect(b.compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});

test("a reader who can't change it still gets the Revisions line (D2: readVersions, not update)", () => {
  render(PublishBox, { props: { ...base, readOnly: true, ...rev(3) } });
  expect(screen.getByText("You can view this page but not change it.")).toBeTruthy();
  expect(screen.getByText("Revisions: 3")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Browse revisions" }).getAttribute("href")).toBe("/admin/collections/posts/a1/history/");
});
