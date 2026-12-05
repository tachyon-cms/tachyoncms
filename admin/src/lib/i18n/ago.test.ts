import { expect, test } from "vitest";
import { ago } from "./ago.ts";

const now = Date.parse("2026-12-05T12:00:00Z");

test("says how long ago in the largest unit that fits", () => {
  expect(ago("2026-12-05T11:58:00Z", now)).toBe("2m ago");
  expect(ago("2026-12-05T09:00:00Z", now)).toBe("3h ago");
  expect(ago("2026-12-04T12:00:00Z", now)).toBe("yesterday");
  expect(ago("2024-12-05T12:00:00Z", now)).toBe("2y ago");
});
