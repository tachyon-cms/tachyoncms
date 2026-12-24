// Your sessions and API keys as the server lists them (D15, D16): the Password and sessions tab
// counts them for the password warning, and its tables (5.3, 6.x) show them.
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

/** Your API keys. A caller signed in through a key is refused (403) with the server's sentence,
 * which the keys tab shows and the password warning reads as no keys. */
export const listKeys = async (signal?: AbortSignal): Promise<KeyInfo[]> =>
  (await heldRequest<{ docs: KeyInfo[] }>("GET", "/api/auth/keys", { signal })).docs;
