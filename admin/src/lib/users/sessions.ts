// Your sessions and API keys as the server lists them (D15, D16): the Password and sessions tab
// counts them for the password warning, and its tables (5.3, 6.x) show them.
import { ApiError } from "#lib/api/errors.ts";
import { heldRequest } from "#lib/session.svelte.ts";

/** A session as `GET /api/auth/sessions` gives it; `current` is the one asking. */
export type SessionInfo = {
  id: string;
  createdAt: string;
  lastSeenAt: string;
  expiresAt: string;
  userAgent: string | null;
  ip: string | null;
  current: boolean;
};
/** A key as `GET /api/auth/keys` gives it; the secret is never in it. */
export type KeyInfo = { id: string; name: string; prefix: string; scopes: string[]; expiresAt: string | null; lastUsedAt: string | null; createdAt: string };

/** Your sessions, this one included. */
export const listSessions = async (signal?: AbortSignal): Promise<SessionInfo[]> =>
  (await heldRequest<{ docs: SessionInfo[] }>("GET", "/api/auth/sessions", { signal })).docs;

/** Your API keys. A caller the server refuses keys to (403) has none, which isn't an error here. */
export async function listKeys(signal?: AbortSignal): Promise<KeyInfo[]> {
  try {
    return (await heldRequest<{ docs: KeyInfo[] }>("GET", "/api/auth/keys", { signal })).docs;
  } catch (e) {
    if (e instanceof ApiError && e.status === 403) return [];
    throw e;
  }
}
