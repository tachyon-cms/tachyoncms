import { expect, test } from "vitest";
import { FULL, imageEdits, moveFocal, moveHandle } from "./crop.ts";

const on = { crop: true, focal: true, width: 400, height: 300, from: { x: 50, y: 50 } };

test("arrow keys move the focal point 1%, Shift 10%, clamped", () => {
  const p = { x: 40, y: 60 };
  expect(moveFocal(p, "ArrowRight", false)).toEqual({ x: 41, y: 60 });
  expect(moveFocal(p, "ArrowLeft", false)).toEqual({ x: 39, y: 60 });
  expect(moveFocal(p, "ArrowUp", false)).toEqual({ x: 40, y: 59 });
  expect(moveFocal(p, "ArrowDown", true)).toEqual({ x: 40, y: 70 });
  expect(moveFocal({ x: 95, y: 5 }, "ArrowRight", true)).toEqual({ x: 100, y: 5 });
  expect(moveFocal({ x: 95, y: 5 }, "ArrowUp", true)).toEqual({ x: 95, y: 0 });
  expect(moveFocal({ x: 0, y: 100 }, "ArrowLeft", false)).toEqual({ x: 0, y: 100 });
  // Any other key leaves it where it was.
  expect(moveFocal(p, "Enter", false)).toBe(p);
});

test("handles clamp inside the image", () => {
  const r = { x: 10, y: 10, width: 50, height: 50 };
  // An edge moves alone; the opposite edge stays.
  expect(moveHandle(r, "w", -5, 0)).toEqual({ x: 5, y: 10, width: 55, height: 50 });
  expect(moveHandle(r, "e", 5, 0)).toEqual({ x: 10, y: 10, width: 55, height: 50 });
  expect(moveHandle(r, "n", 0, 5)).toEqual({ x: 10, y: 15, width: 50, height: 45 });
  expect(moveHandle(r, "se", 10, 20)).toEqual({ x: 10, y: 10, width: 60, height: 70 });
  // Never past the image's edges.
  expect(moveHandle(r, "nw", -30, -30)).toEqual({ x: 0, y: 0, width: 60, height: 60 });
  expect(moveHandle(r, "se", 90, 90)).toEqual({ x: 10, y: 10, width: 90, height: 90 });
  // Never under 1% across or down, whichever edge moves.
  expect(moveHandle(r, "e", -80, 0)).toEqual({ x: 10, y: 10, width: 1, height: 50 });
  expect(moveHandle(r, "w", 80, 0)).toEqual({ x: 59, y: 10, width: 1, height: 50 });
  expect(moveHandle(r, "s", 0, -80)).toEqual({ x: 10, y: 10, width: 50, height: 1 });
  // The whole rectangle moves without changing size, and stops at the edge.
  expect(moveHandle(r, "move", 70, -20)).toEqual({ x: 50, y: 0, width: 50, height: 50 });
  expect(moveHandle(FULL, "move", 10, 10)).toEqual(FULL);
});

test("nothing changed asks for no edit", () => {
  expect(imageEdits({ crop: FULL, focal: { x: 30, y: 30 } }, { ...on, from: { x: 30, y: 30 } })).toBeNull();
});

test("a focal point alone is sent as it is", () => {
  expect(imageEdits({ crop: FULL, focal: { x: 25, y: 75 } }, on)).toEqual({ focalPoint: { x: 25, y: 75 } });
});

test("a crop goes in whole pixels inside the image, the focal point within it", () => {
  // Half of 3 pixels rounds up both ways; the width gives way so the crop stays inside.
  expect(imageEdits({ crop: { x: 50, y: 0, width: 50, height: 100 }, focal: { x: 75, y: 50 } }, { ...on, width: 3, height: 2 })).toEqual({
    crop: { x: 2, y: 0, width: 1, height: 2, unit: "px" },
    focalPoint: { x: 50, y: 50 },
  });
  // The start stops at the last pixel, so the crop keeps one.
  expect(imageEdits({ crop: { x: 100, y: 0, width: 5, height: 100 }, focal: { x: 50, y: 50 } }, { ...on, width: 3, height: 2 })?.crop).toEqual({
    x: 2,
    y: 0,
    width: 1,
    height: 2,
    unit: "px",
  });
  // A focal point outside the crop is pulled to its nearest edge.
  expect(imageEdits({ crop: { x: 50, y: 50, width: 50, height: 50 }, focal: { x: 10, y: 80 } }, on)).toEqual({
    crop: { x: 200, y: 150, width: 200, height: 150, unit: "px" },
    focalPoint: { x: 0, y: 60 },
  });
});

test("a crop that rounds to the whole image is no crop", () => {
  const crop = { x: 0.3, y: 0, width: 99.7, height: 100 };
  expect(imageEdits({ crop, focal: { x: 50, y: 50 } }, { ...on, width: 100, height: 100 })).toBeNull();
  expect(imageEdits({ crop, focal: { x: 20, y: 50 } }, { ...on, width: 100, height: 100 })).toEqual({ focalPoint: { x: 20, y: 50 } });
});

test("an option that's off is never sent", () => {
  const crop = { x: 0, y: 0, width: 50, height: 50 };
  expect(imageEdits({ crop, focal: { x: 10, y: 10 } }, { ...on, focal: false })).toEqual({ crop: { x: 0, y: 0, width: 200, height: 150, unit: "px" } });
  expect(imageEdits({ crop, focal: { x: 10, y: 10 } }, { ...on, crop: false })).toEqual({ focalPoint: { x: 10, y: 10 } });
});
