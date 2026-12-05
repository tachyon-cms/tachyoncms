import { expect, test } from "vitest";
import { fromUtc, toUtc } from "./dates.ts";

test("dates_round_trip_in_far_zones_and_dst", () => {
  for (const tz of ["Pacific/Auckland", "America/Los_Angeles"]) {
    expect(fromUtc(toUtc("2026-03-08", "12:00", tz), tz)).toEqual({ date: "2026-03-08", time: "12:00" });
  }
  // 02:30 doesn't exist in New York that day (clocks jump from 02:00 to 03:00): it moves forward.
  expect(toUtc("2026-03-08", "02:30", "America/New_York")).toBe("2026-03-08T07:30:00.000Z");
});

test("a far zone is a day ahead of UTC", () => {
  expect(toUtc("2026-03-08", "09:00", "Pacific/Auckland")).toBe("2026-03-07T20:00:00.000Z");
  expect(fromUtc("2026-03-07T20:00:00Z", "Pacific/Auckland")).toEqual({ date: "2026-03-08", time: "09:00" });
});

test("a time that happens twice takes the first", () => {
  // New York falls back from 02:00 EDT to 01:00 EST on 1 November 2026.
  expect(toUtc("2026-11-01", "01:30", "America/New_York")).toBe("2026-11-01T05:30:00.000Z");
});

test("a value that isn't a date reads as empty", () => {
  expect(fromUtc("nope", "UTC")).toEqual({ date: "", time: "" });
});

test("a year before 100 stays that year, not 19xx", () => {
  expect(toUtc("0026-03-08", "12:00", "UTC")).toBe("0026-03-08T12:00:00.000Z");
  expect(fromUtc(toUtc("0026-03-08", "12:00", "Pacific/Auckland"), "Pacific/Auckland")).toEqual({ date: "0026-03-08", time: "12:00" });
});
