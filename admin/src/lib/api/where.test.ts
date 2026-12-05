import { expect, test } from "vitest";
import fixtures from "./fixtures/where.json";
import { encodeQuery, type Query } from "./where.ts";

test("where fixtures encode exactly", () => {
  for (const f of fixtures) expect(encodeQuery(f.query as Query)).toBe(f.encoded);
});

test("an empty query encodes to nothing", () => expect(encodeQuery({})).toBe(""));
