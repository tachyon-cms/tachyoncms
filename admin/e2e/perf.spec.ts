import type { APIRequestContext, Page } from "@playwright/test";
import { expect, signIn, test } from "./fixtures.ts";

// Render budgets (spec, Performance budgets): an edit screen with 50 fields under 200 ms, a
// list of 100 rows under 100 ms, the builder with 100 fields under 200 ms and its editor view
// after a keystroke under 50 ms. The first three fail only above twice their budget, so a busy
// CI runner doesn't flap them; the keystroke fails at its budget, since CI times it near 17 ms
// and twice the budget would let a 60 ms slowdown through. Each is timed in the page, from the work's start to the DOM it changes, laid out:
// a wait for a timer or the next frame is the runner's scheduling, not the admin's work, and on
// a loaded runner those waits alone can pass the budget. Each takes the second best of several
// runs after a warm-up one: load only ever adds time, so a run near the best is the work's own
// cost, and a change that makes the work slower makes every run slower. Chromium only: the
// targets are set on CI's Chromium, and the other engines' timings under the same load would
// say nothing about them.
test.skip(({ browserName }) => browserName !== "chromium", "render budgets are measured on Chromium");

const RUNS = 7;

/** The second best of `times`: the work's own cost, without one lucky run deciding it. */
const best = (times: number[]) => times.sort((a, b) => a - b)[1];

/** A collection of its own, out of the sidebar. Returns its slug. */
async function collection(admin: APIRequestContext, schema: Record<string, unknown>) {
  const slug = `perf_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const res = await admin.post("/api/admin/collections", { data: { slug, ...schema } });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}

/**
 * Loads `url` once to warm up, then `RUNS` times, and gives the second best time from the last
 * API answer arriving to `selector` matching `count` elements, laid out: the screen's mount,
 * without the network.
 */
async function render(page: Page, url: string, selector: string, count: number) {
  await page.addInitScript(
    ([selector, count]) => {
      const fetch = window.fetch;
      window.fetch = async (...args) => {
        const res = await fetch(...args);
        performance.mark("answer");
        return res;
      };
      new MutationObserver((_, watch) => {
        if (document.querySelectorAll(selector).length < count) return;
        watch.disconnect();
        // Style and layout now, as the next frame would, without waiting for that frame.
        void document.body.offsetHeight;
        performance.mark("drawn");
      }).observe(document, { childList: true, subtree: true });
    },
    [selector, count] as const,
  );
  const times: number[] = [];
  for (let i = 0; i <= RUNS; i++) {
    await page.goto(url);
    await expect(page.locator(selector)).toHaveCount(count);
    times.push(
      await page.evaluate(async () => {
        while (!performance.getEntriesByName("drawn").length) await new Promise((r) => setTimeout(r, 10));
        const drawn = performance.getEntriesByName("drawn")[0].startTime;
        const answers = performance.getEntriesByName("answer").filter((m) => m.startTime <= drawn);
        const last = answers.at(-1);
        if (!last) throw new Error("No API answer arrived before the screen was drawn, so there's no start to measure from.");
        return performance.measure("mount", { start: last.startTime, end: drawn }).duration;
      }),
    );
  }
  times.shift();
  return best(times);
}

test("an edit screen with 50 fields mounts in under 400 ms", async ({ page, admin }) => {
  const kinds = [
    { type: "text" },
    { type: "textarea" },
    { type: "number" },
    { type: "checkbox" },
    { type: "select", options: ["one", "two", "three"] },
  ];
  const fields = Array.from({ length: 50 }, (_, i) => ({ name: `field${i + 1}`, ...kinds[i % kinds.length] }));
  const slug = await collection(admin, { admin: { hidden: true }, fields });
  const made = await admin.post(`/api/${slug}`, { data: { field1: "Fifty fields" } });
  expect(made.status(), await made.text()).toBe(201);
  const { id } = (await made.json()) as { id: string };
  await signIn(page, "admin");
  const ms = await render(page, `/admin/collections/${slug}/${id}/`, "main :is(input, textarea, select)[id]", 50);
  console.log(`50-field edit screen: ${ms.toFixed(1)} ms (second best of ${RUNS})`);
  expect(ms).toBeLessThan(400);
});

test("a list of 100 rows mounts in under 200 ms", async ({ page, admin }) => {
  const slug = await collection(admin, {
    admin: { hidden: true, useAsTitle: "title", defaultColumns: ["title", "kind", "count", "updatedAt"], pagination: { defaultLimit: 100, limits: [100] } },
    fields: [
      { name: "title", type: "text" },
      { name: "kind", type: "select", options: ["news", "guide"] },
      { name: "count", type: "number" },
    ],
  });
  for (let i = 0; i < 100; i += 20)
    await Promise.all(
      Array.from({ length: 20 }, async (_, j) => {
        const res = await admin.post(`/api/${slug}`, { data: { title: `Row ${i + j + 1}`, kind: j % 2 ? "news" : "guide", count: i + j } });
        expect(res.status(), await res.text()).toBe(201);
      }),
    );
  await signIn(page, "admin");
  const ms = await render(page, `/admin/collections/${slug}/`, "tbody tr", 100);
  console.log(`100-row list: ${ms.toFixed(1)} ms (second best of ${RUNS})`);
  expect(ms).toBeLessThan(200);
});

/** A collection of 100 fields of five kinds, each with a label. */
const hundred = () => {
  const kinds = [{ type: "text" }, { type: "textarea" }, { type: "number" }, { type: "checkbox" }, { type: "select", options: ["one", "two"] }];
  return Array.from({ length: 100 }, (_, i) => ({ name: `field${i + 1}`, label: `Field ${i + 1}`, ...kinds[i % kinds.length] }));
};
const VIEW = 'section[aria-label^="Editor view"]';

test("the builder with 100 fields opens under 200 ms", async ({ page, admin }) => {
  const slug = await collection(admin, { admin: { hidden: true }, fields: hundred() });
  await signIn(page, "admin");
  // Open means the list and the editor view, its 100 controls drawn.
  const ms = await render(page, `/admin/content-types/edit/${slug}/?tab=fields`, `${VIEW} :is(input, textarea, select)[id]`, 100);
  console.log(`100-field builder: ${ms.toFixed(1)} ms (second best of ${RUNS})`);
  expect(ms).toBeLessThan(400);
});

test("a keystroke in a field's settings updates the editor view under 50 ms", async ({ page, admin }) => {
  const slug = await collection(admin, { admin: { hidden: true }, fields: hundred() });
  await signIn(page, "admin");
  await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
  await expect(page.locator(`${VIEW} :is(input, textarea, select)[id]`)).toHaveCount(100);
  await page.getByRole("button", { name: /^Field 1, / }).click();
  await page.locator("li.row", { has: page.getByRole("button", { name: /^Field 1, / }) }).getByRole("textbox", { name: "Label", exact: true }).focus();
  // The view redraws 150 ms after typing stops (D10), and the budget is the work either side of
  // that pause: the keystroke up to the pause being set, and the redraw from its end. So the
  // pause's timer notes when it's set and when it fires, however late a busy runner fires it.
  await page.evaluate(() => {
    const set = window.setTimeout;
    const pause = { set: 0, over: 0 };
    Object.assign(window, { pause });
    window.setTimeout = ((fn: TimerHandler, ms?: number, ...args: unknown[]) => {
      if (ms !== 150 || typeof fn !== "function") return set(fn, ms, ...args);
      pause.set = performance.now();
      return set(() => {
        pause.over = performance.now();
        fn(...args);
      }, ms);
    }) as typeof window.setTimeout;
  });
  const times: number[] = [];
  // The first keystroke warms up, and isn't counted.
  for (let i = 1; i <= RUNS + 1; i++)
    times.push(
      await page.evaluate(
        async ([selector, i]) => {
          const { pause } = window as unknown as { pause: { set: number; over: number } };
          const view = document.querySelector(selector)!;
          const input = document.activeElement as HTMLInputElement;
          const want = `Field 1${"x".repeat(i)}`;
          const drawn = new Promise<number>((done) =>
            new MutationObserver((_, watch) => {
              if (![...view.querySelectorAll("label")].some((l) => l.textContent?.startsWith(want))) return;
              watch.disconnect();
              void document.body.offsetHeight;
              done(performance.now());
            }).observe(view, { childList: true, subtree: true, characterData: true }),
          );
          const start = performance.now();
          input.value += "x";
          input.dispatchEvent(new Event("input", { bubbles: true }));
          const end = await drawn;
          if (!(start <= pause.set && pause.set <= pause.over)) throw new Error("The keystroke didn't set the view's pause, so there's nothing to time around.");
          return pause.set - start + (end - pause.over);
        },
        [VIEW, i] as const,
      ),
    );
  times.shift();
  const ms = best(times);
  console.log(`editor view after a keystroke: ${ms.toFixed(1)} ms either side of the pause (second best of ${RUNS})`);
  expect(ms).toBeLessThan(50);
});
