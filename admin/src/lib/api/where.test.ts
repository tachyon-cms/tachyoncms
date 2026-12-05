import { expect, test } from "vitest";
import fixtures from "./fixtures/where.json";
import { encodeQuery, type Query } from "./where.ts";

test("where fixtures encode exactly", () => {
  for (const f of fixtures) expect(encodeQuery(f.query as Query)).toBe(f.encoded);
});

test("an empty query encodes to nothing", () => expect(encodeQuery({})).toBe(""));

test("leaves out parameters with no value", () =>
  expect(encodeQuery({ sort: undefined, page: 1, joins: false })).toBe("page=1&joins=false"));

test("a lone surrogate encodes instead of throwing", () =>
  expect(encodeQuery({ where: { title: { like: "a\uD800" } } })).toBe("where[title][like]=a%EF%BF%BD"));
