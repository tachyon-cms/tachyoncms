import { expect, test } from "vitest";
import { MAX_WORDS, wordDiff, type Part } from "./words";

const same = (text: string): Part => ({ kind: "same", text });
const del = (text: string): Part => ({ kind: "del", text });
const ins = (text: string): Part => ({ kind: "ins", text });

test("insert, delete, replace", () => {
  expect(wordDiff("save 40% on", "save 35% on")).toEqual([same("save "), del("40%"), ins("35%"), same(" on")]);
  expect(wordDiff("a c", "a b c")).toEqual([same("a "), ins("b "), same("c")]);
  expect(wordDiff("a b c", "a c")).toEqual([same("a "), del("b "), same("c")]);
});

test("empty sides", () => {
  expect(wordDiff("", "a b")).toEqual([ins("a b")]);
  expect(wordDiff("a b", "")).toEqual([del("a b")]);
  expect(wordDiff("", "")).toEqual([]);
});

test("unicode and emoji", () => {
  expect(wordDiff("👍🏽 ok", "👍🏿 ok")).toEqual([del("👍🏽"), ins("👍🏿"), same(" ok")]);
  const parts = wordDiff("caf\u00e9", "cafe\u0301")!;
  expect(parts).toEqual([del("caf\u00e9"), ins("cafe\u0301")]);
});

test("whitespace runs are no change, paragraphs are", () => {
  expect(wordDiff("a  b", "a b")).toEqual([same("a b")]);
  expect(wordDiff("a b", "a\nb")).toEqual([same("a\nb")]);
  expect(wordDiff("a\nb", "a\n\nb")).toEqual([same("a"), del("\n"), ins("\n\n"), same("b")]);
  expect(wordDiff("a b", "a\n\nb")).toEqual([same("a"), del(" "), ins("\n\n"), same("b")]);
});

test("hostile text", () => {
  expect(wordDiff("a\u00A0b x", "a b y")).toEqual([same("a b "), del("x"), ins("y")]);
  expect(wordDiff("<script>", "<script> <b>")).toEqual([same("<script>"), ins(" <b>")]);
  expect(wordDiff("e\u0301 x", "e\u0301 y")).toEqual([same("e\u0301 "), del("x"), ins("y")]);
});

const words = (n: number, p: string) => Array.from({ length: n }, (_, i) => p + i).join(" ");

test("the cap", () => {
  expect(wordDiff(words(MAX_WORDS + 1, "w"), "a")).toBeNull();
  expect(wordDiff("a", words(MAX_WORDS + 1, "w"))).toBeNull();
  expect(Array.isArray(wordDiff(words(MAX_WORDS, "w"), words(MAX_WORDS, "w")))).toBe(true);
});

test("two long different texts finish quickly", () => {
  const t = performance.now();
  const parts = wordDiff(words(MAX_WORDS, "a"), words(MAX_WORDS, "b"))!;
  expect(performance.now() - t).toBeLessThan(200);
  expect(parts.map((p) => p.kind)).toEqual(["del", "ins"]);
});

test("mostly different texts read as one replacement, not fragments", () => {
  const parts = wordDiff(words(1000, "a"), words(1000, "b"))!;
  expect(parts.map((p) => p.kind)).toEqual(["del", "ins"]);
  expect(wordDiff("x y z", "p q r")).toEqual([del("x y z"), ins("p q r")]);
});

test("a mid-size diff goes through the table and puts delete before insert", () => {
  const mid = words(700, "w");
  expect(wordDiff(`X ${mid} Y`, `P ${mid} Q`)).toEqual([del("X"), ins("P"), same(` ${mid} `), del("Y"), ins("Q")]);
});
