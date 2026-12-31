import { spawn } from "node:child_process";
import type { APIRequestContext } from "@playwright/test";
import { ADMIN, PASSWORD, apiAs, expect, expectAccessible, ownInstall, signIn, test } from "./fixtures.ts";

/** Holds `slug`'s collection row in a transaction of its own, as a slow change would: a schema
 * change waits for it, while reads and the request that queues the job don't. */
async function hold(db: string, slug: string) {
  const psql = spawn("psql", [db, "-q", "-t", "-A", "-v", "ON_ERROR_STOP=1"], { stdio: ["pipe", "pipe", "inherit"] });
  const held = new Promise<void>((done, fail) => {
    psql.stdout.on("data", (b: Buffer) => b.toString().includes("held") && done());
    psql.once("exit", (code) => fail(new Error(`psql exited with ${code}`)));
    psql.once("error", fail);
  });
  psql.stdin.write(`BEGIN; SELECT 'held' FROM collections WHERE slug = '${slug}' FOR UPDATE;\n`);
  await held;
  return async () => {
    // Its connection may have gone already, and then there's nothing to wait for.
    if (psql.exitCode !== null || psql.signalCode !== null) return;
    const gone = new Promise((done) => psql.once("exit", done));
    psql.stdin.end("ROLLBACK;\n");
    await gone;
  };
}

// Above 5 rows a schema change runs as a job (S14), on an install of its own.
test("a change over 6 documents runs as a job; leaving and coming back shows Changing… then the result", async ({ page }) => {
  const own = await ownInstall({ env: { TACHYON_JOBS__SCHEMA_INLINE_ROWS: "5" } });
  let release: (() => Promise<void>) | undefined;
  let api: APIRequestContext | undefined;
  try {
    const made = await page.request.post(`${own.base}/api/setup`, { data: { ...ADMIN, password: PASSWORD, token: own.setupToken }, headers: { origin: own.base } });
    expect(made.status()).toBe(201);
    api = await apiAs(ADMIN.email, PASSWORD, own.base);
    const res = await api.post("/api/admin/collections", {
      data: {
        slug: "notes",
        labels: { singular: "Note", plural: "Notes" },
        fields: [
          { name: "title", type: "text", label: "Title" },
          { name: "excerpt", type: "text", label: "Excerpt" },
        ],
      },
    });
    expect(res.status(), await res.text()).toBe(201);
    for (let i = 1; i <= 6; i++) expect((await api.post("/api/notes", { data: { title: `Note ${i}`, excerpt: `Excerpt ${i}` } })).status()).toBe(201);

    await signIn(page, { email: ADMIN.email }, own.base);
    await page.goto(`${own.base}/admin/content-types/edit/notes/?tab=fields`);
    await page.getByRole("button", { name: "More: Excerpt" }).click();
    await page.getByRole("button", { name: "Delete" }).click();
    await page.getByRole("button", { name: "Review and save" }).click();
    // The preview is a job too; its answer is the review.
    const box = page.getByRole("dialog", { name: "Review changes to Notes" });
    await expect(box.getByText("Excerpt is removed. 6 of 6 notes have one; it's deleted from them.")).toBeVisible();
    await expectAccessible(page);

    // The change waits on the row, so it's seen running.
    release = await hold(own.db, "notes");
    await box.getByRole("button", { name: "Delete Excerpt from 6 notes and save" }).click();
    await expect(box.getByText("This is a big change (6 notes), so it runs in the background. You can leave this page; it carries on.")).toBeVisible();
    await expect(box.getByRole("status")).toHaveText("Running");
    await expectAccessible(page);
    await box.getByRole("button", { name: "Close" }).click();
    await expect(box).toBeHidden();

    // Leaving doesn't ask: the change is saved, just not done yet.
    page.on("dialog", (d) => void d.dismiss());
    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Content types" }).click();
    await expect(page).toHaveURL(`${own.base}/admin/content-types/`);
    const notes = page.getByRole("region", { name: "Content types" }).getByRole("row").filter({ has: page.getByRole("rowheader", { name: "Notes", exact: true }) });
    await expect(notes).toContainText("Changing…");
    await expectAccessible(page);

    // Back in the builder, it's read-only while it runs, then loads the result.
    await notes.getByRole("link", { name: "Notes", exact: true }).click();
    await expect(page.getByRole("main").getByText(/^A change to Notes is running \(started .+\)\. You can edit once it's done\.$/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Add field", exact: true })).toBeDisabled();
    await expectAccessible(page);
    await release();
    release = undefined;
    await expect(page.getByRole("main").getByText(/^A change to Notes is running/)).toBeHidden({ timeout: 15_000 });
    await expect(page.getByRole("button", { name: /^Title, / })).toBeVisible();
    await expect(page.getByRole("button", { name: /^Excerpt, / })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Add field", exact: true })).toBeEnabled();

    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Content types" }).click();
    await expect(page).toHaveURL(`${own.base}/admin/content-types/`);
    await expect(notes).toBeVisible();
    await expect(notes).not.toContainText("Changing…");
    const { docs } = (await (await api.get("/api/notes?limit=10")).json()) as { docs: Record<string, unknown>[] };
    expect(docs).toHaveLength(6);
    for (const d of docs) expect(d).not.toHaveProperty("excerpt");
  } finally {
    await api?.dispose();
    await release?.();
    await own.stop();
  }
});
