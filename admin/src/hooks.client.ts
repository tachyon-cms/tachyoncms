import type { HandleClientError } from "@sveltejs/kit/hooks";
import { ApiError } from "#lib/api/errors.ts";
import { t } from "#lib/i18n/t.ts";
import { request } from "#lib/api/client.ts";
import { errorText, heldRequest, signOut } from "#lib/session.svelte.ts";

// The e2e suite's handle on the API client, for writes no screen makes yet (a held save, a
// write from a tab another account took over). Only `vite build --mode e2e` keeps it.
if (import.meta.env.MODE === "e2e") Object.assign(window, { tachyonE2E: { request, heldRequest, signOut } });

/** An API failure keeps its words and request ID on the error page; SvelteKit's 404 gets the
 * admin's words; anything else is a bug. */
export const handleError: HandleClientError = (caught) => {
  if (caught.kind === "app") return caught.error;
  if (caught.kind === "framework") {
    return { message: caught.error.status === 404 ? t("errors.notFound") : t("errors.unexpected") };
  }
  if (caught.error instanceof ApiError) {
    const { text, requestId } = errorText(caught.error);
    return { message: text, requestId };
  }
  return { message: t("errors.unexpected") };
};
