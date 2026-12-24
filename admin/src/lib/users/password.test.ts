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
    if (first) a.set([231, 230]);
    first = false;
    return a;
  };
  // 231 is the first byte rejected; 230 % 33 = 32 is the last symbol.
  const p = generatePassword(fill);
  expect(p.startsWith("z2")).toBe(true);
  expect(p).toBe(`z${ALPHABET[0].repeat(3)}-2222-2222-2222`);
});

test("a random source with no usable bytes throws rather than hanging", () => {
  expect(() => generatePassword((a) => a.fill(255))).toThrow("no usable bytes");
  expect(() => generatePassword(() => new Uint8Array(0))).toThrow("no usable bytes");
});

test("the check agrees with the server on every fixture", () => {
  for (const c of checks) expect([c.password, checkPassword(c.password, c.email)]).toEqual([c.password, c.problem as PasswordProblem | null]);
});

test("each problem reads as the server's sentence", async () => {
  await usersText();
  expect(problemText("short")).toBe("A password needs at least 12 characters.");
  expect(problemText("email")).toBe("A password can't be the account's email.");
});
