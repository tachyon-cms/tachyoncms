import { t } from "#lib/i18n/t.ts";

export type Device = { browser: string; system: string | null };

// Order matters: real agents carry several tokens (Edge says Chrome and Safari too).
const browsers: [string, RegExp][] = [
  ["Edge", /Edg(?:e|A|iOS)?\//],
  ["Opera", /OPR\/|OPT\/|OPiOS\//],
  ["Samsung Internet", /SamsungBrowser\//],
  ["Vivaldi", /Vivaldi\//],
  ["Yandex", /YaBrowser\//],
  ["UC Browser", /UCBrowser\//],
  ["Headless Chrome", /HeadlessChrome\//],
  ["Chrome", /\bChrome\/|CriOS\//],
  ["Firefox", /Firefox\/|FxiOS\//],
  ["Android Browser", /Android.*Version\/[\w.]+/],
  ["Safari", /Version\/[\w.]+.*Safari\//],
];
// iPhone and Android before macOS and Linux, whose words their agents also carry.
const systems: [string, RegExp][] = [
  ["iPhone", /iPhone/],
  ["iPad", /iPad/],
  ["Android", /Android/],
  ["ChromeOS", /CrOS/],
  ["Windows", /Windows/],
  ["macOS", /Mac OS X/],
  ["Linux", /Linux/],
];

/** A session's browser and system from its user agent, or null when it isn't one we can read.
 * shortcut: an iPadOS 13+ iPad sends Macintosh and reads as macOS; nothing in the string tells them apart. */
export function deviceWords(ua: string | null): Device | null {
  if (!ua || ua.length > 300) return null;
  const system = systems.find(([, re]) => re.test(ua))?.[0] ?? null;
  const browser = browsers.find(([, re]) => re.test(ua))?.[0] ?? /^(?!Mozilla\/)([A-Za-z][\w.-]{0,39})\/[\w.]+/.exec(ua)?.[1];
  return browser ? { browser, system } : null;
}

export const deviceText = (d: Device | null): string =>
  d === null ? t("account.sessions.unknown") : d.system === null ? d.browser : t("account.sessions.device", { browser: d.browser, system: d.system });
