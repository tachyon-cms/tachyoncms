import { expect, test } from "vitest";
import { storedOptions, valueFrom } from "./choices.ts";

test("choices store bare values until a label differs", () => {
  expect(storedOptions([{ label: "Small", value: "Small" }, { label: "Large", value: "Large" }])).toEqual(["Small", "Large"]);
  expect(storedOptions([{ label: "Small", value: "Small" }, { label: "Extra large", value: "extra_large" }])).toEqual([
    { label: "Small", value: "Small" },
    { label: "Extra large", value: "extra_large" },
  ]);
  expect(storedOptions([])).toEqual([]);
});

test("derived choice values stay unique and non-empty", () => {
  expect(valueFrom("A b", [])).toBe("a_b");
  expect(valueFrom("A-b", ["a_b"])).toBe("a_b_2");
  expect(valueFrom("A b", ["a_b", "a_b_2"])).toBe("a_b_3");
  expect(valueFrom("!!!", ["a_b", "a_b_2"])).toBe("choice_1");
  expect(valueFrom("", ["choice_1"])).toBe("choice_2");
  expect(valueFrom("Crème brûlée", [])).toBe("creme_brulee");
  expect(valueFrom("価格", [])).toBe("choice_1");
});
