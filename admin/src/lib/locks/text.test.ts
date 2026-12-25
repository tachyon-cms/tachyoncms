import { expect, test, vi } from "vitest";
import { addText } from "#lib/i18n/t.ts";
import { locksText } from "./text.ts";

vi.mock("#lib/i18n/t.ts", async (actual) => ({ ...(await actual<typeof import("#lib/i18n/t.ts")>()), addText: vi.fn() }));

test("a failed text load is tried again on the next call", async () => {
  vi.mocked(addText).mockImplementationOnce(() => {
    throw new Error("chunk gone");
  });
  await expect(locksText()).rejects.toThrow("chunk gone");
  await expect(locksText()).resolves.toBeUndefined();
  expect(addText).toHaveBeenCalledTimes(2);
  await locksText(); // cached once it worked
  expect(addText).toHaveBeenCalledTimes(2);
});
