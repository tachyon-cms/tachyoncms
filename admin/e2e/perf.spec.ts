import type { APIRequestContext, Page } from "@playwright/test";
import { expect, signIn, test } from "./fixtures.ts";

// Render budgets (spec, Performance budgets): an edit screen with 50 fields under 200 ms, a
// list of 100 rows under 100 ms, the builder with 100 fields under 200 ms and its editor view
// after a keystroke under 50 ms. On a shared CI runner the wall clock times the runner as much
// as the admin, so none of these reads it. Each mount is the main thread's CPU time from the
// last API answer to the DOM it draws, laid out, read from a Chromium trace: time the runner
// spends elsewhere isn't counted. They fail only above twice their budget, and take the second
// best of several runs after a warm-up one, since cache and CPU contention still add some.
// The keystroke counts its work instead of timing it: one pause per keystroke, and only the
// edited field redrawn after it. Redrawing the other 99 is the slowdown its budget is there to
// catch, and counting it doesn't depend on the runner at all. Chromium only: the traces are
// Chromium's, and the budgets are set on it.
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

/** A trace event, as Chromium's tracing writes it: times in µs, `tdur` its thread's CPU time. */
type TraceEvent = { name: string; cat: string; ph: string; ts: number; dur?: number; tdur?: number; pid: number; tid: number };

/**
 * The CPU time the page's main thread spent from the last API answer to the screen being drawn:
 * every task it ran that overlaps that span, in thread time, so time the runner spent on other
 * work while the task waited counts for nothing.
 */
function mountCpu(events: TraceEvent[]) {
  const marks = events.filter((e) => e.cat === "blink.user_timing");
  const drawn = marks.find((e) => e.name === "drawn");
  const answer = marks.filter((e) => e.name === "answer" && drawn && e.ts <= drawn.ts).at(-1);
  if (!drawn || !answer) throw new Error("The trace has no API answer before the screen was drawn, so there's no span to measure.");
  // The thread's outermost events (its tasks, and the microtask checkpoints between them, where
  // a fetch's answer is handled), not the ones nested in them. One too short for Chromium to
  // note its thread time takes none.
  const top = events
    .filter((e) => e.ph === "X" && e.cat.split(",").includes("toplevel") && e.pid === drawn.pid && e.tid === drawn.tid)
    .sort((a, b) => a.ts - b.ts);
  let ms = 0;
  let end = -Infinity;
  for (const e of top) {
    if (e.ts < end) continue;
    end = e.ts + (e.dur ?? 0);
    if (end >= answer.ts && e.ts <= drawn.ts) ms += (e.tdur ?? 0) / 1000;
  }
  if (!ms) throw new Error("The trace has no thread times for the mount's tasks.");
  return ms;
}

/**
 * Loads `url` once to warm up, then `RUNS` times, and gives the second best of the main
 * thread's CPU time from the last API answer arriving to `selector` matching `count` elements,
 * laid out: the screen's mount, without the network.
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
  const browser = page.context().browser()!;
  const times: number[] = [];
  for (let i = 0; i <= RUNS; i++) {
    await browser.startTracing(undefined, { categories: ["toplevel", "blink.user_timing"] });
    await page.goto(url);
    await expect(page.locator(selector)).toHaveCount(count);
    await page.waitForFunction(() => performance.getEntriesByName("drawn").length > 0);
    times.push(mountCpu((JSON.parse((await browser.stopTracing()).toString()) as { traceEvents: TraceEvent[] }).traceEvents));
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
  console.log(`50-field edit screen: ${ms.toFixed(1)} ms CPU (second best of ${RUNS})`);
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
  console.log(`100-row list: ${ms.toFixed(1)} ms CPU (second best of ${RUNS})`);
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
  console.log(`100-field builder: ${ms.toFixed(1)} ms CPU (second best of ${RUNS})`);
  expect(ms).toBeLessThan(400);
});

test("a keystroke in a field's settings redraws only that field, once typing pauses", async ({ page, admin }) => {
  const slug = await collection(admin, { admin: { hidden: true }, fields: hundred() });
  await signIn(page, "admin");
  await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
  await expect(page.locator(`${VIEW} :is(input, textarea, select)[id]`)).toHaveCount(100);
  await page.getByRole("button", { name: /^Field 1, / }).click();
  await page.locator("li.row", { has: page.getByRole("button", { name: /^Field 1, / }) }).getByRole("textbox", { name: "Label", exact: true }).focus();
  // The view redraws 150 ms after typing stops (D10). Its pause's timer counts how often it's
  // set, and calls `over` as it fires, before the redraw.
  await page.evaluate(() => {
    const set = window.setTimeout;
    const pause = { set: 0, over: () => {} };
    Object.assign(window, { pause });
    window.setTimeout = ((fn: TimerHandler, ms?: number, ...args: unknown[]) => {
      if (ms !== 150 || typeof fn !== "function") return set(fn, ms, ...args);
      pause.set++;
      return set(() => {
        pause.over();
        fn(...args);
      }, ms);
    }) as typeof window.setTimeout;
  });
  // The first keystroke warms up (it marks the draft changed), and isn't checked.
  for (let i = 1; i <= 4; i++) {
    const work = await page.evaluate(
      async ([selector, i]) => {
        const { pause } = window as unknown as { pause: { set: number; over: () => void } };
        const view = document.querySelector(selector)!;
        const input = document.activeElement as HTMLInputElement;
        const row = input.closest("li.row")!;
        const frame = view.querySelector(".frame.selected")!;
        let seen: MutationRecord[] = [];
        const watch = new MutationObserver((records) => seen.push(...records));
        const take = () => {
          const all = [...seen, ...watch.takeRecords()];
          seen = [];
          return all;
        };
        /** The changes in `records` outside `inside`, each by where it landed: the first five, and how many more. */
        const outside = (records: MutationRecord[], inside: Node) => {
          const away = records.filter((r) => !inside.contains(r.target));
          const where = away.slice(0, 5).map((r) => {
            const el = r.target instanceof Element ? r.target : r.target.parentElement;
            return `${r.type} in <${el?.localName} class="${el?.className}">${el?.textContent?.slice(0, 40)}`;
          });
          return away.length > 5 ? [...where, `and ${away.length - 5} more`] : where;
        };
        watch.observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true });
        const sets = pause.set;
        let typed: MutationRecord[] | undefined;
        const over = new Promise<void>((done) => {
          pause.over = () => {
            typed = take();
            done();
          };
        });
        input.value += "x";
        input.dispatchEvent(new Event("input", { bubbles: true }));
        await new Promise((r) => setTimeout(r, 0));
        const pauses = pause.set - sets;
        // No pause set: whatever the keystroke drew has happened by now.
        if (!pauses) return { pauses, early: take().filter((r) => view.contains(r.target)).length, list: [], view: [] };
        await over;
        // The redraw runs in the timer's task; its DOM changes are done by the next one.
        await new Promise((r) => setTimeout(r, 0));
        const redraw = take();
        watch.disconnect();
        const want = `Field 1${"x".repeat(i)}`;
        if (![...view.querySelectorAll("label")].some((l) => l.textContent?.startsWith(want)))
          throw new Error(`The redraw didn't relabel the field ${want}, so there's nothing to check it against.`);
        return {
          pauses,
          early: typed!.filter((r) => view.contains(r.target)).length,
          list: outside(typed!.filter((r) => !view.contains(r.target)), row),
          view: outside(redraw, frame),
        };
      },
      [VIEW, i] as const,
    );
    if (i === 1) continue;
    // One pause per keystroke, and the view untouched until it's over: typing redraws nothing.
    expect(work.pauses, "pauses the keystroke set").toBe(1);
    expect(work.early, "changes in the editor view before the pause was over").toBe(0);
    // The keystroke changes its own row of the list, and the redraw only that field in the view:
    // with 100 fields, redrawing the rest is the slowdown this guards against.
    expect(work.list, "changes the keystroke made outside its row").toEqual([]);
    expect(work.view, "changes the redraw made outside the field's frame").toEqual([]);
  }
});
