import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, test, vi } from "vitest";
import { addText } from "#lib/i18n/t.ts";
import { session } from "#lib/session.svelte.ts";
import { accountBody, isSelf, saveLabel, usersColumns, usersText, usersTitle } from "./users.ts";

vi.mock("#lib/i18n/t.ts", async (actual) => ({ ...(await actual<typeof import("#lib/i18n/t.ts")>()), addText: vi.fn() }));

const ann = { email: "ann@example.com", role: "author" };

test("only changed account keys are sent", () => {
  expect(accountBody({ email: "a@x.io", role: "author" }, { role: "editor" })).toEqual({ role: "editor" });
  expect(accountBody({ email: "a@x.io", role: "author" }, { role: "author", password: "" })).toEqual({});
  expect(accountBody({ email: "a@x.io", role: "author" }, { email: "b@x.io", currentPassword: "p" })).toEqual({ email: "b@x.io", currentPassword: "p" });
  // The current password goes only with an email change.
  expect(accountBody({ email: "a@x.io", role: "author" }, { currentPassword: "p", password: "kq7m" })).toEqual({ password: "kq7m" });
});

test("an email that differs only in case or spaces isn't a change", () => {
  expect(accountBody(ann, { email: "  Ann@Example.com " })).toEqual({});
  expect(accountBody(ann, { email: " bob@example.com " })).toEqual({ email: "bob@example.com" });
});

test("the email is trimmed as the server's Rust trim does: U+0085 goes, U+FEFF stays", () => {
  expect(accountBody({ email: "ann@x.io", role: "author" }, { email: "ann@x.io\u0085" })).toEqual({});
  expect(accountBody({ email: "ann@x.io", role: "author" }, { email: "\u0085bob@x.io\u0085" })).toEqual({ email: "bob@x.io" });
  expect(accountBody({ email: "ann@x.io", role: "author" }, { email: "ann@x.io\ufeff" })).toEqual({ email: "ann@x.io\ufeff" });
});

test("isSelf is true for the signed-in user's id only", () => {
  session.me = null;
  expect(isSelf("u1")).toBe(false);
  session.me = { id: "u1", email: "ann@example.com", role: "admin" };
  expect(isSelf("u1")).toBe(true);
  expect(isSelf("u2")).toBe(false);
  expect(isSelf("")).toBe(false);
});

test("create sends email, role and password", () =>
  expect(accountBody(null, { email: "a@x.io", role: "viewer", password: "kq7m-x2pd-9fhw" })).toEqual({ email: "a@x.io", role: "viewer", password: "kq7m-x2pd-9fhw" }));

test("the Save label names the costliest change", () => {
  expect(saveLabel(ann, { password: "kq7m", role: "editor" })).toBe("saveAndSetPassword");
  expect(saveLabel(ann, { role: "editor" })).toBe("saveAndChangeRole");
  expect(saveLabel(ann, { email: "bob@example.com" })).toBe("save");
  expect(saveLabel(null, { email: "a@x.io", role: "viewer", password: "kq7m" })).toBe("saveAndSetPassword");
});

test("users columns put email and role after the title", () => {
  expect(usersColumns(["name", "bio", "updatedAt"], "name")).toEqual(["name", "email", "role", "bio", "updatedAt"]);
  expect(usersTitle({ slug: "users", fields: [] })).toBe("name");
  expect(usersTitle({ slug: "users", fields: [], admin: { useAsTitle: "nick" } })).toBe("nick");
});

test("users columns never repeat the title, email or role", () =>
  expect(usersColumns(["role", "bio", "email", "name", "updatedAt"], "name")).toEqual(["name", "email", "role", "bio", "updatedAt"]));

test("a failed text load is tried again on the next call", async () => {
  vi.mocked(addText).mockImplementationOnce(() => {
    throw new Error("chunk gone");
  });
  await expect(usersText()).rejects.toThrow("chunk gone");
  await expect(usersText()).resolves.toBeUndefined();
  expect(addText).toHaveBeenCalledTimes(2);
  await usersText(); // cached once it worked
  expect(addText).toHaveBeenCalledTimes(2);
});

// Every users special case in shared code, per file: U1-U7, spec D3: change both together.
// Filled as steps 4 and 7-9 add calls, each in the same change as its call.
// The D2 permission gate is a users case outside D3's table: its file's count carries a "D2 gate" comment when it's added.
const EXPECTED: Record<string, number> = {
  // One `users`, read by account mode (U7), the D2 gate (a permission gate outside D3's
  // U table), C10's Not found for the create screen until step 8, the Account box in place
  // of the publish box, so no Trash (U5, D8), and the move to Your account (U6).
  "lib/edit/Edit.svelte": 1,
  // One `users`, read by the D2 gate, C10's missing Add new and U2-U4.
  "routes/collections/[slug]/+page.svelte": 1,
};

test("every users special case goes through isUsers", () => {
  const src = fileURLToPath(new URL("../../", import.meta.url));
  const found: Record<string, number> = {};
  for (const dir of ["lib/edit", "lib/list", "routes/collections"]) {
    for (const file of readdirSync(src + dir, { recursive: true, encoding: "utf8" })) {
      if (!/\.(ts|svelte)$/.test(file) || /\.test\.ts$/.test(file)) continue;
      const count = readFileSync(`${src}${dir}/${file}`, "utf8").match(/\bisUsers\(/g)?.length ?? 0;
      if (count) found[`${dir}/${file}`] = count;
    }
  }
  expect(found).toEqual(EXPECTED);
});
