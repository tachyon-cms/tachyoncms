import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { audit, auditSource, screenOf } from "./axe-audit.mjs";

const gaps = (src: string) => {
  const { opened, checked } = auditSource(src);
  return [...opened].filter((o) => !checked.has(o));
};

test("every screen and dialog the e2e suite opens is checked with axe somewhere", () => {
  expect(audit(fileURLToPath(new URL("../e2e", import.meta.url)))).toEqual([]);
});

test("screens are told apart by their URL", () => {
  expect(screenOf('"/admin/"', "")).toBe("dashboard");
  expect(screenOf("`${base}/admin/sign-in/`", "")).toBe("sign-in");
  expect(screenOf("`/admin/collections/${slug}/?search=Pear`", "")).toBe("list");
  expect(screenOf('"/admin/collections/articles/new/"', "")).toBe("create screen");
  expect(screenOf("`/admin/collections/${slug}/${doc.id}/`", "")).toBe("edit screen");
  expect(screenOf("/\\/admin\\/collections\\/library\\/new\\/$/", "")).toBe("file create screen");
  expect(screenOf("`/admin/collections/${slug}/`", "const slug = await pics(admin);")).toBe("media library");
  expect(screenOf("list", "const list = `/admin/collections/${slug}/`;")).toBe("list");
  expect(screenOf("doc.href", "")).toBe("edit screen");
  expect(screenOf("someUrl", "")).toBeUndefined();
});

test("the content types routes are their own screen kinds", () => {
  expect(screenOf('"/admin/content-types/"', "")).toBe("content types");
  expect(screenOf('"/admin/content-types/new/?kind=global"', "")).toBe("content type create");
  expect(screenOf("`/admin/content-types/edit/${slug}/?tab=fields`", "")).toBe("builder");
  expect(screenOf("/\\/admin\\/content-types\\/edit\\/new\\/$/", "")).toBe("builder");
});

test("Your account's Password and sessions tab is its own screen kind", () => {
  expect(screenOf("/\\/admin\\/account\\/security\\/$/", "")).toBe("account security");
  expect(screenOf('"/admin/account/security/"', "")).toBe("account security");
});

test("the users list is its own screen kind, as without the ability it says so instead (D2)", () => {
  expect(screenOf('"/admin/collections/users/"', "")).toBe("users list");
  expect(screenOf("/\\/admin\\/collections\\/users\\/$/", "")).toBe("users list");
  expect(screenOf("`/admin/collections/users/${u.id}/`", "")).toBe("user edit");
});

test("edit user, add user and Your account's Profile tab are their own screen kinds (D22)", () => {
  expect(screenOf("`${own.base}/admin/collections/users/${bea.id}/`", "")).toBe("user edit");
  expect(screenOf("/\\/admin\\/collections\\/users\\/[^/]+\\/$/", "")).toBe("user edit");
  expect(screenOf('"/admin/collections/users/new/"', "")).toBe("user create");
  expect(screenOf('"/admin/account/"', "")).toBe("account profile");
  expect(screenOf("`${own.base}/admin/account/`", "")).toBe("account profile");
  expect(screenOf("/\\/admin\\/account\\/$/", "")).toBe("account profile");
});

test("Roles is its own screen kind (D10)", () => {
  expect(screenOf('"/admin/settings/roles/"', "")).toBe("roles");
  expect(screenOf("/\\/admin\\/settings\\/roles\\/$/", "")).toBe("roles");
});

test("a document's History and a global's History are one screen kind (D1)", () => {
  expect(screenOf("`/admin/collections/${slug}/${id}/history/`", "")).toBe("history");
  expect(screenOf("/\\/admin\\/collections\\/hist_x\\/[^/]+\\/history\\/$/", "")).toBe("history");
  expect(screenOf("`/admin/globals/${slug}/history/`", "")).toBe("history");
  expect(screenOf("`/admin/globals/${slug}/`", "")).toBe("global");
  expect(screenOf("`/admin/collections/${slug}/${id}/`", "")).toBe("edit screen");
});

test("Tools › Jobs is its own screen kind, whatever its view", () => {
  expect(screenOf("`${own.base}/admin/tools/jobs/`", "")).toBe("tools jobs");
  expect(screenOf("`${own.base}/admin/tools/jobs/?state=all`", "")).toBe("tools jobs");
  expect(screenOf("/\\/admin\\/tools\\/jobs\\/\\?state=failed$/", "")).toBe("tools jobs");
});

test("Your account's API keys tab is its own screen kind", () => {
  expect(screenOf("/\\/admin\\/account\\/keys\\/$/", "")).toBe("account keys");
  expect(screenOf('"/admin/account/keys/"', "")).toBe("account keys");
});

test("a screen or dialog with axe after it is checked; one without, or with axe only before it, isn't", () => {
  const src = `
test("a", async ({ page }) => {
  await page.goto("/admin/");
  await expectAccessible(page);
  await page.goto("/admin/globals/settings/");
  const d = page.getByRole("dialog", { name: "Link" });
});
test("b", async ({ page }) => {
  await expectAccessible(page);
  await page.goto("/admin/collections/pages/new/");
});
`;
  expect(gaps(src).sort()).toEqual(["create screen", 'dialog "Link"', "global"]);
});

test("a dialog closes with the next screen, so axe there doesn't count for it", () => {
  const src = `
test("a", async ({ page }) => {
  await page.goto("/admin/collections/pages/new/");
  await page.getByRole("dialog", { name: "Link" }).click();
  await page.goto("/admin/");
  await expectAccessible(page);
});
`;
  expect(gaps(src).sort()).toEqual(["create screen", 'dialog "Link"']);
});

test("what a helper outside the tests opens counts where it's called", () => {
  const src = `
const dialog = (page: Page) => page.getByRole("dialog", { name: "Edit image" });

async function open(page: Page, id: string) {
  await page.goto(\`/admin/collections/photos/1/\`);
  await expect(dialog(page)).toBeVisible();
}

test("a", async ({ page }) => {
  await open(page, "1");
  await expectAccessible(page);
});
`;
  const { opened, checked } = auditSource(src);
  expect([...opened].sort()).toEqual(['dialog "Edit image"', "file edit screen"]);
  expect([...checked].sort()).toEqual(['dialog "Edit image"', "file edit screen"]);
});

test("a helper inside a describe block counts too, and isn't taken for a test's own step", () => {
  const src = `
test.describe("stale", () => {
  const dialog = (page: Page) => page.getByRole("dialog", { name: "Changed since you opened it" });

  async function opened(page: Page) {
    await page.goto(doc.href);
    await expect(dialog(page)).toBeVisible();
  }

  test("a", async ({ page }) => {
    await opened(page);
    await expectAccessible(page);
  });

  test("b", async ({ page }) => {
    await page.goto("/admin/");
  });
});
`;
  expect(gaps(src)).toEqual(["dashboard"]);
});

test("finding too few screens or dialogs is an error, not a pass: the patterns must have broken", () => {
  const dir = mkdtempSync(join(tmpdir(), "axe-audit-"));
  writeFileSync(join(dir, "a.spec.ts"), 'test("a", async ({ page }) => {\n  await page.goto("/admin/");\n  await expectAccessible(page);\n});\n');
  expect(() => audit(dir)).toThrow(/found only 1 kind of screen and 0 dialogs/);
});

test("axe-audit knows the trash list", () => {
  expect(screenOf("`/admin/collections/x/?status=trash`", "")).toBe("trash list");
  expect(screenOf("`/admin/collections/${slug}/?search=a&status=trash`", "")).toBe("trash list");
  expect(screenOf("`/admin/collections/${slug}/?status=draft`", "")).toBe("list");
});

test("axe-audit knows the trashed document", () => {
  expect(screenOf('"/admin/collections/x/trash/y/"', "")).toBe("trashed document");
  expect(screenOf("`/admin/collections/${slug}/trash/${id}/`", "")).toBe("trashed document");
  // A document whose id happens to start with "trash" is still an edit screen.
  expect(screenOf('"/admin/collections/x/trashy/"', "")).toBe("edit screen");
});

test("admin step 4's screens and dialogs are counted, and each is checked (D12)", () => {
  const dir = fileURLToPath(new URL("../e2e", import.meta.url));
  const opened = new Set<string>();
  const checked = new Set<string>();
  for (const name of readdirSync(dir).filter((f) => f.endsWith(".spec.ts"))) {
    const r = auditSource(readFileSync(join(dir, name), "utf8"));
    r.opened.forEach((o) => opened.add(o));
    r.checked.forEach((c) => checked.add(c));
  }
  // RestoreProblem's dialog is named by the document's title, a variable the audit can't read;
  // trash.spec's "the Trash and its dialogs pass axe" checks it.
  const step4 = [
    "history",
    "trash list",
    "trashed document",
    'dialog "Restore this version?"',
    `dialog "Permanently delete 1 document? This can't be undone."`,
    `dialog "Permanently delete 2 documents? This can't be undone."`,
    `dialog "Permanently delete all 2 documents in the Trash? This can't be undone."`,
    `dialog "Permanently delete the 1 document in the Trash? This can't be undone."`,
    'dialog "Ada Admin is editing this article."',
    'dialog "Eddie Editor is editing Shop Settings."',
    `dialog "You're editing this in another tab."`,
    `dialog "Taking back replaces your unsaved changes with Eddie Editor's last save."`,
  ];
  for (const s of step4) {
    expect(opened, s).toContain(s);
    expect(checked, s).toContain(s);
  }
});
