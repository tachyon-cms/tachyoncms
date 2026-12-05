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

const base = { label: "article", fields: ["Slug", "Summary"], onchoose: () => {} };

test("Save my changes says their changes stay", () => {
  render(StaleDialog, { props: base });
  expect(screen.getByRole("button", { name: "Save my changes" })).toBeTruthy();
  expect(screen.getByText("Their changes to Slug and Summary stay.")).toBeTruthy();
  expect(screen.queryByText(/^Publishing includes/)).toBeNull();
});

test("when the action was Publish, it says what publishing includes", () => {
  render(StaleDialog, { props: { ...base, fields: ["Slug"], publishing: true } });
  expect(screen.getByText("Publishing includes their changes to Slug.")).toBeTruthy();
});
