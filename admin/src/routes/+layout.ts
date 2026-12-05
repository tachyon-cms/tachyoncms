import { redirect } from "@sveltejs/kit";
import { safeNext } from "#lib/next.ts";
import { errorText, loadSession, loadSetup, session } from "#lib/session.svelte.ts";
import type { LayoutLoad } from "./$types";

// A single-page app: the server sends index.html for every admin path and the
// browser renders it, so nothing runs or is prerendered at build time.
export const ssr = false;
export const prerender = false;
export const trailingSlash = "always";

let booted: Promise<void> | undefined;

/** Once per page load: is setup needed, and who is signed in. */
function boot(): Promise<void> {
  booted ??= (async () => {
    await loadSetup();
    if (!session.setup.needed) await loadSession();
  })().catch((e: unknown) => {
    booted = undefined; // the next navigation tries again
    throw e;
  });
  return booted;
}

// Every screen but sign-in and setup needs a session; setup is the only screen until it's done.
export const load: LayoutLoad = async ({ url }) => {
  try {
    await boot();
  } catch (e) {
    // Shown by the layout itself: thrown from the root layout's load, SvelteKit would run
    // this load again for its error page, then fall back to a static page outside the admin.
    return { bootError: errorText(e) };
  }
  // The router adds the trailing slash after load, so `/admin/sign-in` arrives without it.
  const path = url.pathname.endsWith("/") ? url.pathname : `${url.pathname}/`;
  if (session.setup.needed) {
    if (path !== "/admin/setup/") redirect(307, "/admin/setup/");
  } else if (path === "/admin/setup/") {
    redirect(307, "/admin/sign-in/");
  } else if (path === "/admin/sign-in/") {
    if (session.me) redirect(307, safeNext(url.searchParams.get("next"), url.origin));
  } else if (!session.me) {
    redirect(307, `/admin/sign-in/?next=${encodeURIComponent(path + url.search)}`);
  }
  return {};
};
