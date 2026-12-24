// The client's mirror of tachyon_core::auth::check_password (spec D6), and the temporary password maker.
// fixtures/password-checks.json runs against both, so a change to one side fails until the other follows.
import { t } from "#lib/i18n/t.ts";
import { trimWhiteSpace } from "#lib/users/whitespace.ts";

/** 33 symbols, with no 0 O 1 l I to misread when a password is read out or copied by hand. */
export const ALPHABET = "23456789abcdefghijkmnopqrstuvwxyz";
// Bytes from here up would favour the first symbols, so they're thrown away.
const LIMIT = 256 - (256 % ALPHABET.length);

// The cast is safe: the only array passed in is a plain new Uint8Array, never a shared buffer.
/** 16 symbols, about 80 bits, in fours: "kq7m-x2pd-9fhw-3ntb". */
export function generatePassword(fill: (a: Uint8Array) => Uint8Array = (a) => crypto.getRandomValues(a as Uint8Array<ArrayBuffer>)): string {
  let out = "";
  // Real random bytes fill it in one round almost always; a source that gives nothing usable mustn't hang.
  for (let round = 0; out.length < 16; round++) {
    if (round === 100) throw new Error("the random source gave no usable bytes");
    for (const b of fill(new Uint8Array(32))) if (b < LIMIT && out.length < 16) out += ALPHABET[b % ALPHABET.length];
  }
  return out.match(/.{4}/g)!.join("-");
}

export type PasswordProblem = "short" | "long" | "repeated" | "email";

/** The server's checks in its order; lengths count characters (code points), as Rust's chars() does. */
export function checkPassword(p: string, email: string): PasswordProblem | null {
  const chars = [...p];
  if (chars.length < 12) return "short";
  if (chars.length > 256) return "long";
  if (chars.every((c) => c === chars[0])) return "repeated";
  if (p.toLowerCase() === trimWhiteSpace(email).toLowerCase()) return "email";
  return null;
}

// C11: these keys live in users.json; a screen that shows them without loading it awaits usersText() first.
export const problemText = (p: PasswordProblem): string =>
  ({ short: t("users.password.short"), long: t("users.password.long"), repeated: t("users.password.repeated"), email: t("users.password.email") })[p];
