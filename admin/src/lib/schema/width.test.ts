import { expect, test } from "vitest";
import { isSize, sizeOf } from "./width.ts";

// The server's own table (`width_must_be_a_real_size` in tachyon-core/src/schema.rs), and more.
test.each([
  ["50%", true],
  ["240px", true],
  ["33.3%", true],
  ["100%", true],
  ["half%", false],
  ["0px", false],
  ["150%", false],
  ["-5%", false],
  ["%", false],
  ["NaNpx", false],
  ["infpx", false],
  ["50.px", false],
  ["1e2px", false],
  ["+50%", false],
  [".5%", false],
  ["12.5px", true],
  [`${"9".repeat(400)}px`, false],
  ["50% ", false],
  ["50%; background: url(x)", false],
  ["50%;}", false],
  ["calc(50%)", false],
])("%s is a size: %s", (width, ok) => {
  expect(isSize(width)).toBe(ok);
});

test("only a size is kept", () => {
  expect(sizeOf("50%")).toBe("50%");
  expect(sizeOf("50%; background: url(x)")).toBeUndefined();
  expect(sizeOf(50)).toBeUndefined();
  expect(sizeOf(undefined)).toBeUndefined();
});
