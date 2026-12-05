import type { HandleClientError } from "@sveltejs/kit/hooks";
import { ApiError } from "#lib/api/errors.ts";
import { t } from "#lib/i18n/t.ts";
import { errorText } from "#lib/session.svelte.ts";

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
