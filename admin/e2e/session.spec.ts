import type { APIRequestContext, Page } from "@playwright/test";
import { PASSWORD, apiAs, expect, expectAccessible, newUser, signIn, test, uniqueTitle } from "./fixtures.ts";

// No screen saves anything yet, so a save here is the page's own API client, reached through
// the handle an e2e build (`npm run build:e2e`) leaves on window.
type Call = "request" | "heldRequest";

/** Runs `fn` of the page's client; "ok", or the error's title. */
function call(page: Page, fn: Call, method: string, path: string, opts?: Record<string, unknown>) {
  return page.evaluate(
    async ([fn, method, path, opts]) => {
      const client = (window as unknown as { tachyonE2E: Record<Call, (...a: unknown[]) => Promise<unknown>> })
        .tachyonE2E;
      try {
        await client[fn](method, path, opts);
        return "ok";
      } catch (e) {
        return (e as { title?: string }).title ?? String(e);
      }
    },
    [fn, method, path, opts] as const,
  );
}

/** Every write the page sends to the API, as "METHOD /path", from now on. */
function writes(page: Page): string[] {
  const seen: string[] = [];
  page.on("request", (r) => {
    const url = new URL(r.url());
    if (r.method() !== "GET" && url.pathname.startsWith("/api/")) seen.push(`${r.method()} ${url.pathname}`);
  });
  return seen;
}

/** Ends every other session of `email` from a second signed-in client, as an Admin's
 * "sign out everywhere" would. */
async function endOtherSessions(email: string) {
  const other = await apiAs(email);
  const { docs } = (await (await other.get("/api/auth/sessions")).json()) as { docs: { id: string; current: boolean }[] };
  for (const s of docs.filter((s) => !s.current)) {
    const res = await other.delete(`/api/auth/sessions/${s.id}`);
    expect(res.ok(), await res.text()).toBe(true);
  }
  await other.dispose();
}

async function newTopic(admin: APIRequestContext) {
  const name = uniqueTitle("Topic");
  const res = await admin.post("/api/topics", { data: { name } });
  expect(res.status(), await res.text()).toBe(201);
  return { id: ((await res.json()) as { id: string }).id, name };
}

const topicName = async (admin: APIRequestContext, id: string) =>
  ((await (await admin.get(`/api/topics/${id}`)).json()) as { name: string }).name;

const expiredDialog = (page: Page) => page.getByRole("dialog", { name: "Your session has expired" });

test("a session ended elsewhere asks for the password on save, then saves once", async ({ page, admin }) => {
  const topic = await newTopic(admin);
  const user = await newUser(admin, "editor");
  await signIn(page, user);
  // As an edit screen would: read it, then save it.
  expect(await call(page, "request", "GET", `/api/topics/${topic.id}`)).toBe("ok");
  await endOtherSessions(user.email);

  const sent = writes(page);
  const name = uniqueTitle("Renamed");
  const save = call(page, "heldRequest", "PATCH", `/api/topics/${topic.id}`, { json: { name } });
  const dialog = expiredDialog(page);
  await expect(dialog).toBeVisible();
  await expect(dialog.getByLabel("Password", { exact: true })).toBeFocused();
  await expectAccessible(page);

  // Only a choice ends the dialog, and the page behind it stays out of reach.
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(dialog).toBeVisible();
  expect(await page.evaluate(() => document.querySelector("dialog")?.matches(":modal"))).toBe(true);
  expect(await page.evaluate(() => document.querySelector("dialog")?.contains(document.activeElement))).toBe(true);
  const behind = page.getByRole("button", { name: "Sign out" });
  await expect(behind).toHaveCount(1);
  await expect(behind.click({ trial: true, timeout: 1000 })).rejects.toThrow();

  await dialog.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await dialog.getByRole("button", { name: "Sign in" }).click();
  expect(await save).toBe("ok");
  await expect(dialog).toBeHidden();
  // The refused one, then the one replay.
  expect(sent.filter((w) => w.startsWith("PATCH"))).toEqual([`PATCH /api/topics/${topic.id}`, `PATCH /api/topics/${topic.id}`]);
  expect(await topicName(admin, topic.id)).toBe(name);
  await expect(page.getByRole("button", { name: "Sign out" })).toBeVisible();
});

test("signing in as someone else meanwhile drops the held save", async ({ page, context, admin }) => {
  const topic = await newTopic(admin);
  const ann = await newUser(admin, "editor");
  const bob = await newUser(admin, "editor");
  await signIn(page, ann);
  expect(await call(page, "request", "GET", `/api/topics/${topic.id}`)).toBe("ok");
  await endOtherSessions(ann.email);

  const sent = writes(page);
  const save = call(page, "heldRequest", "PATCH", `/api/topics/${topic.id}`, { json: { name: uniqueTitle() } });
  const dialog = expiredDialog(page);
  await expect(dialog).toBeVisible();

  const other = await context.newPage();
  await signIn(other, bob);
  await expect(dialog.getByText(`You're now signed in as ${bob.name}; your unsaved changes weren't saved.`)).toBeVisible();
  expect(await save).toBe("Your unsaved changes weren't saved, because someone else is signed in now.");
  await expectAccessible(page);

  await dialog.getByRole("button", { name: "Reload" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("button", { name: "Sign out" })).toBeVisible();
  expect(sent.filter((w) => w.startsWith("PATCH"))).toEqual([`PATCH /api/topics/${topic.id}`]);
  expect(await topicName(admin, topic.id)).toBe(topic.name);
});

test("an account switch in another tab blocks every write here", async ({ page, context, admin }) => {
  const topic = await newTopic(admin);
  const ann = await newUser(admin, "editor");
  const bob = await newUser(admin, "editor");
  await signIn(page, ann);

  const other = await context.newPage();
  await other.goto("/admin/");
  await other.getByRole("button", { name: "Sign out" }).click();
  await expect(other).toHaveURL(/\/admin\/sign-in\/$/);
  // Told by the other tab, not on its next focus.
  await expect(expiredDialog(page)).toBeVisible();
  await signIn(other, bob);
  const dialog = expiredDialog(page);
  await expect(dialog.getByText(`You're now signed in as ${bob.name}; your unsaved changes weren't saved.`)).toBeVisible();

  // Nothing typed as Ann is saved as Bob, held or not.
  const sent = writes(page);
  const path = `/api/topics/${topic.id}`;
  expect(await call(page, "heldRequest", "PATCH", path, { json: { name: uniqueTitle() } })).toBe(
    "Your unsaved changes weren't saved, because someone else is signed in now.",
  );
  expect(await call(page, "request", "POST", "/api/topics", { json: { name: uniqueTitle() } })).toBe(
    "Your unsaved changes weren't saved, because someone else is signed in now.",
  );

  // Signing out here doesn't sign Bob out: the logout is a write too, and it never leaves.
  // Sign-out ends in a page load of sign-in, which sends whoever is signed in (Bob) on to
  // the dashboard; the logout would have gone before that load.
  const reloaded = page.waitForEvent("load");
  await page.evaluate(() => {
    void (window as unknown as { tachyonE2E: { signOut: () => Promise<void> } }).tachyonE2E.signOut();
  });
  await reloaded;
  await expect(dialog).toBeHidden();
  await expect(page).toHaveURL(/\/admin\/$/);
  await expect(page.getByRole("button", { name: "Sign out" })).toBeVisible();
  expect(sent).toEqual([]);
  expect(await topicName(admin, topic.id)).toBe(topic.name);
  const me = (await (await other.request.get("/api/auth/me")).json()) as { email: string };
  expect(me.email).toBe(bob.email);
  await other.reload();
  await expect(other.getByRole("button", { name: "Sign out" })).toBeVisible();
});

test("a dead session is noticed when the tab comes back into view", async ({ page, admin }) => {
  const user = await newUser(admin, "editor");
  await signIn(page, user);
  await endOtherSessions(user.email);
  await expect(expiredDialog(page)).toBeHidden();
  await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await expect(expiredDialog(page)).toBeVisible();
});

test("a dead session is noticed when a document it could read is a 404", async ({ page, admin }) => {
  // Topics are for signed-in readers: signed out, one is not found.
  const topic = await newTopic(admin);
  const user = await newUser(admin, "editor");
  await signIn(page, user);
  expect(await call(page, "request", "GET", `/api/topics/${topic.id}`)).toBe("ok");
  await endOtherSessions(user.email);
  expect(await call(page, "request", "GET", `/api/topics/${topic.id}`)).toBe("Not found");
  await expect(expiredDialog(page)).toBeVisible();
});
