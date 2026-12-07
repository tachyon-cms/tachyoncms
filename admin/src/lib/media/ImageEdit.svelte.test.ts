// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import ImageEdit from "./ImageEdit.svelte";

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

const doc = { url: "/api/pics/file/cat.png", alt: "A cat", width: 400, height: 300, focalX: 50, focalY: 50 };
const props = (over: Record<string, unknown> = {}) => ({
  doc,
  upload: { crop: true, focalPoint: true },
  onsave: vi.fn(() => Promise.resolve()),
  onclose: vi.fn(),
  ...over,
});
const focal = () => screen.getByRole("slider", { name: "Focal point" });
const number = (name: string) => screen.getByRole("spinbutton", { name }) as HTMLInputElement;

test("arrow keys move the focal point, and say where it is", async () => {
  render(ImageEdit, { props: props() });
  expect(focal().getAttribute("aria-valuetext")).toBe("50% across, 50% down");
  await fireEvent.keyDown(focal(), { key: "ArrowRight" });
  await fireEvent.keyDown(focal(), { key: "ArrowDown", shiftKey: true });
  expect(focal().getAttribute("aria-valuetext")).toBe("51% across, 60% down");
  expect(screen.getByText("51% across, 60% down")).toBeTruthy();
});

test("the number inputs crop by keyboard, and Save sends the edit in pixels", async () => {
  const p = props();
  render(ImageEdit, { props: p });
  expect([number("X").value, number("Y").value, number("Width").value, number("Height").value]).toEqual(["0", "0", "100", "100"]);
  await fireEvent.input(number("Width"), { target: { value: "50" } });
  await fireEvent.input(number("X"), { target: { value: "80" } });
  // X can only go as far as the width leaves room for.
  expect(number("X").value).toBe("50");
  expect(screen.getByText("Crops to 200 × 300 px")).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(p.onsave).toHaveBeenCalledWith({ crop: { x: 200, y: 0, width: 200, height: 300, unit: "px" }, focalPoint: { x: 0, y: 50 } }, expect.anything());
});

test("a crop handle moves by arrow keys", async () => {
  render(ImageEdit, { props: props() });
  const corner = screen.getByRole("button", { name: "Crop corner, bottom right" });
  await fireEvent.keyDown(corner, { key: "ArrowLeft", shiftKey: true });
  await fireEvent.keyDown(corner, { key: "ArrowUp" });
  expect([number("Width").value, number("Height").value]).toEqual(["90", "99"]);
});

test("Reset puts back what it opened with", async () => {
  render(ImageEdit, { props: props({ doc: { ...doc, focalX: 20, focalY: 30 } }) });
  await fireEvent.keyDown(focal(), { key: "ArrowRight" });
  await fireEvent.input(number("Height"), { target: { value: "40" } });
  await fireEvent.click(screen.getByRole("button", { name: "Reset" }));
  expect(focal().getAttribute("aria-valuetext")).toBe("20% across, 30% down");
  expect(number("Height").value).toBe("100");
});

test("Cancel and Escape change nothing", async () => {
  const p = props();
  render(ImageEdit, { props: p });
  await fireEvent.keyDown(focal(), { key: "ArrowRight" });
  await fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await fireEvent(document.querySelector("dialog")!, new Event("cancel", { cancelable: true }));
  expect(p.onclose).toHaveBeenCalledTimes(2);
  expect(p.onsave).not.toHaveBeenCalled();
});

test("Save with nothing changed only closes", async () => {
  const p = props();
  render(ImageEdit, { props: p });
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(p.onsave).not.toHaveBeenCalled();
  expect(p.onclose).toHaveBeenCalled();
});

test("a refusal keeps the dialog open with the server's message", async () => {
  const err = new ApiError({ status: 422, title: "Invalid", errors: [{ path: "uploadEdits.crop.width", message: "reaches past the image, which is 400 pixels wide" }] });
  const p = props({ onsave: vi.fn(() => Promise.reject(err)) });
  render(ImageEdit, { props: p });
  await fireEvent.keyDown(focal(), { key: "ArrowLeft" });
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect((await screen.findByRole("alert")).textContent).toBe("Not saved: reaches past the image, which is 400 pixels wide");
  expect(document.querySelector("dialog")!.open).toBe(true);
  expect(p.onclose).not.toHaveBeenCalled();
});

test("only what the collection allows is offered", () => {
  render(ImageEdit, { props: props({ upload: { crop: false, focalPoint: true } }) });
  expect(focal()).toBeTruthy();
  expect(screen.queryByRole("spinbutton", { name: "Width" })).toBeNull();
  cleanup();
  render(ImageEdit, { props: props({ upload: { crop: true, focalPoint: false } }) });
  expect(screen.queryByRole("slider")).toBeNull();
  expect(number("Width")).toBeTruthy();
});
