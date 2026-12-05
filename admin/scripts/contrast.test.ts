import { readFileSync } from "node:fs";
import { expect, test } from "vitest";

const css = readFileSync(new URL("../src/lib/ui/tokens.css", import.meta.url), "utf8");

function token(name: string): string {
  const m = css.match(new RegExp(`${name}:\\s*(#[0-9a-fA-F]{6})\\b`));
  if (!m) throw new Error(`${name} is not a hex colour in tokens.css`);
  return m[1];
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

// [foreground, background, minimum ratio]: text 4.5, controls and focus 3 (spec D21).
const PAIRS: [string, string, number][] = [
  ["--c-side-text", "--c-side-bg", 4.5],
  ["--c-side-muted", "--c-side-bg", 4.5],
  ["--c-side-active", "--c-side-bg", 4.5],
  ["--c-text", "--c-bg", 4.5],
  ["--c-text", "--c-surface", 4.5],
  ["--c-muted", "--c-bg", 4.5],
  ["--c-muted", "--c-surface", 4.5],
  ["--c-accent", "--c-bg", 4.5],
  ["--c-accent", "--c-surface", 4.5],
  ["--c-danger", "--c-surface", 4.5],
  ["--c-danger", "--c-bg", 4.5],
  ["--c-warn", "--c-surface", 4.5],
  ["--c-warn", "--c-bg", 4.5],
  ["--c-ok", "--c-surface", 4.5],
  ["--c-ok", "--c-bg", 4.5],
  ["--c-surface", "--c-accent", 4.5], // white text on a primary button
  ["--c-border", "--c-surface", 3],
  ["--c-border", "--c-bg", 3],
  ["--c-accent", "--c-surface", 3], // --c-focus is --c-accent
  ["--c-accent", "--c-bg", 3],
];

test.each(PAIRS)("%s on %s is at least %d:1", (fg, bg, min) => {
  expect(ratio(token(fg), token(bg))).toBeGreaterThanOrEqual(min);
});

test("--c-focus is --c-accent, which the pairs above cover", () =>
  expect(css).toMatch(/--c-focus:\s*var\(--c-accent\)/));
