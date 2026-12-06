// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test } from "vitest";
import StaleDialog from "./StaleDialog.svelte";

beforeEach(() => {
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
});
afterEach(cleanup);

const base = { label: "article", theirs: ["Slug", "Summary"], both: [] as string[], onchoose: () => {} };

test("Save my changes says their changes stay", () => {
  render(StaleDialog, { props: base });
  expect(screen.getByRole("button", { name: "Save my changes" })).toBeTruthy();
  expect(screen.getByText("Their changes to Slug and Summary stay.")).toBeTruthy();
  expect(screen.queryByText(/^Publishing includes/)).toBeNull();
});

test("when the action was Publish, it says what publishing includes", () => {
  render(StaleDialog, { props: { ...base, theirs: ["Slug"], publishing: true } });
  expect(screen.getByText("Publishing includes their changes to Slug.")).toBeTruthy();
});

test("a field both changed is said to be replaced, not kept", () => {
  render(StaleDialog, { props: { ...base, theirs: ["Slug"], both: ["Title"], publishing: true } });
  expect(screen.getByText("Saving replaces their Title with yours.")).toBeTruthy();
  expect(screen.getByText("Their changes to Slug stay.")).toBeTruthy();
  expect(screen.getByText("Publishing includes their changes to Slug.")).toBeTruthy();
  expect(screen.getAllByRole("listitem").map((li) => li.textContent)).toEqual(["Title", "Slug"]);
});

test("with only fields both changed, nothing is said to stay", () => {
  render(StaleDialog, { props: { ...base, theirs: [], both: ["Title"], publishing: true } });
  expect(screen.queryByText(/stay\.$/)).toBeNull();
  expect(screen.queryByText(/^Publishing includes/)).toBeNull();
});
