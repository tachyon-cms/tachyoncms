// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, expect, test, vi } from "vitest";
import DropZone from "./DropZone.svelte";

afterEach(cleanup);

const png = (name: string) => new File(["x"], name, { type: "image/png" });
const drop = (zone: Element, files: File[]) =>
  fireEvent.drop(zone, { dataTransfer: { files, types: ["Files"] } });

test("bulk only with bulkUpload", async () => {
  const onfiles = vi.fn();
  render(DropZone, { upload: { mimeTypes: ["image/*"] }, onfiles });
  const input = screen.getByLabelText("Choose a file") as HTMLInputElement;
  expect(input.type).toBe("file");
  expect(input.multiple).toBe(false);
  expect(input.accept).toBe("image/*");
  const zone = screen.getByRole("group", { name: "Upload" });
  await drop(zone, [png("a.png"), png("b.png")]);
  expect(onfiles).not.toHaveBeenCalled();
  expect(screen.getByRole("alert").textContent).toBe("Drop one file at a time here.");
  await drop(zone, [png("a.png")]);
  expect(onfiles).toHaveBeenCalledWith([expect.objectContaining({ name: "a.png" })]);
});

test("with bulkUpload, several files go at once, by picker or by drop", async () => {
  const onfiles = vi.fn();
  render(DropZone, { upload: { bulkUpload: true, filesizeLimit: 2_000_000 }, onfiles });
  const input = screen.getByLabelText("Choose files") as HTMLInputElement;
  expect(input.multiple).toBe(true);
  expect(input.hasAttribute("accept")).toBe(false);
  expect(screen.getByText("Any type of file, up to 2 MB each.")).toBeTruthy();
  await drop(screen.getByRole("group", { name: "Upload" }), [png("a.png"), png("b.png")]);
  expect(onfiles).toHaveBeenLastCalledWith([expect.objectContaining({ name: "a.png" }), expect.objectContaining({ name: "b.png" })]);
  Object.defineProperty(input, "files", { value: [png("c.png")], configurable: true });
  await fireEvent.change(input);
  expect(onfiles).toHaveBeenLastCalledWith([expect.objectContaining({ name: "c.png" })]);
  // Cleared, so choosing the same file again still counts.
  expect(input.value).toBe("");
});

test("disabled, it takes nothing", async () => {
  const onfiles = vi.fn();
  render(DropZone, { upload: {}, onfiles, disabled: true });
  expect((screen.getByLabelText("Choose a file") as HTMLInputElement).disabled).toBe(true);
  await drop(screen.getByRole("group", { name: "Upload" }), [png("a.png")]);
  expect(onfiles).not.toHaveBeenCalled();
});
