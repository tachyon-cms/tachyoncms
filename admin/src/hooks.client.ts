import type { ClientInit, HandleClientError } from "@sveltejs/kit/hooks";
import { ApiError } from "#lib/api/errors.ts";
import { t } from "#lib/i18n/t.ts";
import { request } from "#lib/api/client.ts";
import { errorText, heldRequest, session, signOut } from "#lib/session.svelte.ts";
import { takeSetupToken } from "#lib/setup/token.ts";

// First thing, before the router reads the address: the setup link's token leaves it.
export const init: ClientInit = () => takeSetupToken();

// The e2e suite's handle on the API client, for writes no screen makes yet (a held save, a
// write from a tab another account took over). Only `vite build --mode e2e` keeps it.
if (import.meta.env.MODE === "e2e") Object.assign(window, { tachyonE2E: { request, heldRequest, signOut } });

// A chunk that won't load means the admin was rebuilt since this page loaded: Vite reports
// its own dynamic imports here, and handleError gets the router's.
if (typeof window !== "undefined") window.addEventListener("vite:preloadError", () => (session.appUpdated = true));

/** The words each browser gives a module that couldn't be fetched. */
const missingChunk = (e: unknown) =>
  e instanceof TypeError && /dynamically imported module|Importing a module script failed/.test(e.message);

/** An API failure keeps its words and request ID on the error page; SvelteKit's 404 gets the
 * admin's words; anything else is a bug. */
export const handleError: HandleClientError = (caught) => {
  if (caught.kind === "app") return caught.error;
  if (caught.kind === "framework") {
    return { message: caught.error.status === 404 ? t("errors.notFound") : t("errors.unexpected") };
  }
  if (missingChunk(caught.error)) {
    session.appUpdated = true;
    return { message: t("app.updated") };
  }
  if (caught.error instanceof ApiError) {
    const { text, requestId } = errorText(caught.error);
    return { message: text, requestId };
  }
  return { message: t("errors.unexpected") };
};
