import { expect, test } from "vitest";
import checks from "./fixtures/password-checks.json";
import { ALPHABET, checkPassword, generatePassword, problemText, type PasswordProblem } from "./password.ts";
import { usersText } from "./users.ts";

test("the generator uses 16 symbols of the alphabet in fours", () => {
  for (let i = 0; i < 1000; i++) {
    const p = generatePassword();
    expect(p).toMatch(/^[2-9a-km-z]{4}(-[2-9a-km-z]{4}){3}$/);
    expect(checkPassword(p, "a@b.co")).toBeNull();
  }
});

test("bytes past the last whole alphabet are rejected", () => {
  let first = true;
  const fill = (a: Uint8Array) => {
    a.fill(0);
    if (first) a.set([231, 255]);
    first = false;
    return a;
  };
  const p = generatePassword(fill);
  expect(p[0]).toBe(ALPHABET[0]);
  expect(p).toBe("2222-2222-2222-2222");
});

test("the check agrees with the server on every fixture", () => {
  for (const c of checks) expect([c.password, checkPassword(c.password, c.email)]).toEqual([c.password, c.problem as PasswordProblem | null]);
});

test("each problem reads as the server's sentence", async () => {
  await usersText();
  expect(problemText("short")).toBe("A password needs at least 12 characters.");
  expect(problemText("email")).toBe("A password can't be the account's email.");
});
