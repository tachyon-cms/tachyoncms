// The users collection's special cases in shared code (spec D3): each one calls isUsers().
import { addText } from "#lib/i18n/t.ts";
import { session, type Schema } from "#lib/session.svelte.ts";
import { trimWhiteSpace } from "#lib/users/whitespace.ts";

export const USERS = "users";
export const isUsers = (slug: string): boolean => slug === USERS;

/** The account keys as loaded, which live outside the profile. */
export type Loaded = { email: string; role: string };
export type AccountChanges = { email?: string; role?: string; password?: string; currentPassword?: string };

const normal = (email: string) => trimWhiteSpace(email).toLowerCase();

/** The account keys a save sends: all given on create, only the changed ones on edit. */
export function accountBody(loaded: Loaded | null, c: AccountChanges): Record<string, string> {
  if (!loaded) return Object.fromEntries(Object.entries({ email: c.email, role: c.role, password: c.password }).filter(([, v]) => v !== undefined)) as Record<string, string>;
  const body: Record<string, string> = {};
  if (c.email !== undefined && normal(c.email) !== normal(loaded.email)) {
    body.email = trimWhiteSpace(c.email);
    if (c.currentPassword) body.currentPassword = c.currentPassword;
  }
  if (c.role !== undefined && c.role !== loaded.role) body.role = c.role;
  if (c.password) body.password = c.password;
  return body;
}

/** The Save button's text key for these changes: a new password outranks a role change. */
export function saveLabel(loaded: Loaded | null, c: AccountChanges): "save" | "saveAndSetPassword" | "saveAndChangeRole" {
  const body = accountBody(loaded, c);
  return body.password ? "saveAndSetPassword" : body.role && loaded ? "saveAndChangeRole" : "save";
}

/** U3: the users schema needn't set useAsTitle; profiles are named by `name`. */
export const usersTitle = (schema: Schema): string => schema.admin?.useAsTitle ?? "name";

/** U2: the title, then the account keys, then the rest as listed, none of them twice. */
export const usersColumns = (columns: string[], title: string): string[] => [title, "email", "role", ...columns.filter((c) => c !== title && c !== "email" && c !== "role")];

export const isSelf = (id: string): boolean => session.me?.id === id;

let text: Promise<void> | undefined;
/** Loads users.json once; shared code calls only this, so the list's chunk doesn't carry it.
 * A failed load isn't kept, so the next call tries again. */
export const usersText = (): Promise<void> =>
  (text ??= import("#lib/i18n/users.json")
    .then((m) => addText(m.default))
    .catch((e: unknown) => {
      text = undefined;
      throw e;
    }));
