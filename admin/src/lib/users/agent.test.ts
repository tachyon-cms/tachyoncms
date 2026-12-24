// A session's raw user agent in words a person reads: browser, then system.
import { expect, test } from "vitest";
import account from "#lib/i18n/account.json";
import { addText } from "#lib/i18n/t.ts";
import { deviceText, deviceWords } from "./agent.ts";

addText(account);

const agents: [string, string, string, string | null][] = [
  ["Firefox/macOS", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:121.0) Gecko/20100101 Firefox/121.0", "Firefox", "macOS"],
  ["Safari/iPhone", "Mozilla/5.0 (iPhone; CPU iPhone OS 17_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.2 Mobile/15E148 Safari/604.1", "Safari", "iPhone"],
  ["Chrome/Windows", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36", "Chrome", "Windows"],
  ["Edge/Windows", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 Edg/120.0.0.0", "Edge", "Windows"],
  ["Opera/Linux", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 OPR/106.0.0.0", "Opera", "Linux"],
  ["Chrome/Android", "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36", "Chrome", "Android"],
  ["Chrome/ChromeOS", "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36", "Chrome", "ChromeOS"],
  ["Safari/iPad", "Mozilla/5.0 (iPad; CPU OS 12_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/12.1 Mobile/15E148 Safari/604.1", "Safari", "iPad"],
  ["Firefox/iPhone", "Mozilla/5.0 (iPhone; CPU iPhone OS 17_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) FxiOS/121.0 Mobile/15E148 Safari/605.1.15", "Firefox", "iPhone"],
];

test.each(agents)("real agents in words: %s", (_n, ua, browser, system) => {
  expect(deviceWords(ua)).toEqual({ browser, system });
});

test("a modern iPad sends Macintosh, so it reads as macOS by design", () => {
  const ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.2 Safari/605.1.15";
  expect(deviceWords(ua)).toEqual({ browser: "Safari", system: "macOS" });
});

test("a tool with a product token is named, with no system", () => {
  expect(deviceWords("curl/8.5.0")).toEqual({ browser: "curl", system: null });
});

test("agent strings that aren't product tokens are unknown", () => {
  for (const ua of ["", null, "<img src=x onerror=alert(1)>", "x".repeat(300)]) expect(deviceWords(ua)).toBeNull();
  expect(deviceWords(`curl/8.5.0 ${"x".repeat(300)}`)).toBeNull();
});

test("the words for a device", () => {
  expect(deviceText({ browser: "Firefox", system: "macOS" })).toBe("Firefox on macOS");
  expect(deviceText({ browser: "curl", system: null })).toBe("curl");
  expect(deviceText(null)).toBe("Unknown device");
});
