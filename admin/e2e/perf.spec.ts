import type { APIRequestContext, Page } from "@playwright/test";
import { expect, signIn, test } from "./fixtures.ts";

// Render budgets (spec, Performance budgets): an edit screen with 50 fields under 200 ms and a
// list of 100 rows under 100 ms, failing only above twice that, so a busy CI runner doesn't
// flap it. Chromium only: the targets are set on CI's Chromium, and the other engines' timings
// under the same load would say nothing about them.
test.skip(({ browserName }) => browserName !== "chromium", "render budgets are measured on Chromium");

const RUNS = 5;

/** A collection of its own, out of the sidebar. Returns its slug. */
async function collection(admin: APIRequestContext, schema: Record<string, unknown>) {
  const slug = `perf_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const res = await admin.post("/api/admin/collections", { data: { slug, ...schema } });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}

/**
 * Loads `url` `RUNS` times and gives the median time from the last API answer arriving to the
 * frame after `selector` matches `count` elements: the screen's mount, without the network.
 */
async function medianRender(page: Page, url: string, selector: string, count: number) {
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
        requestAnimationFrame(() => performance.mark("drawn"));
      }).observe(document, { childList: true, subtree: true });
    },
    [selector, count] as const,
  );
  const times: number[] = [];
  for (let i = 0; i < RUNS; i++) {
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
  times.sort((a, b) => a - b);
  return times[Math.floor(RUNS / 2)];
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
  const ms = await medianRender(page, `/admin/collections/${slug}/${id}/`, "main :is(input, textarea, select)[id]", 50);
  console.log(`50-field edit screen: ${ms.toFixed(1)} ms (median of ${RUNS})`);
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
  const ms = await medianRender(page, `/admin/collections/${slug}/`, "tbody tr", 100);
  console.log(`100-row list: ${ms.toFixed(1)} ms (median of ${RUNS})`);
  expect(ms).toBeLessThan(200);
});
