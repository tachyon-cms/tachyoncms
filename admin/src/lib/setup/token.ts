// The setup token from the link the server logs, `/admin/setup#token=…`: held in memory
// only, never stored, and taken out of the address bar before the router starts, so it isn't
// left in history, a bookmark or a screenshot. In the fragment it never reaches a server.
let token = "";

/** Takes `#token=` off a setup address in place. The client hook's `init` calls it, before
 * the router reads the address or writes its own history entry. A `?token=` is stripped too,
 * so it doesn't linger in history, but never used: a token in the query has been through
 * every proxy log on the way, and no server prints that form. */
export function takeSetupToken(): void {
  const url = new URL(location.href);
  if (!/^\/admin\/setup\/?$/.test(url.pathname)) return;
  const fragment = new URLSearchParams(url.hash.slice(1));
  const sent = fragment.get("token");
  if (sent === null && !url.searchParams.has("token")) return;
  if (sent !== null) {
    token = sent;
    // Any other fragment, such as `#top`, is left exactly as it was.
    fragment.delete("token");
    url.hash = fragment.toString();
  }
  url.searchParams.delete("token");
  history.replaceState(history.state, "", url);
}

/** The token the page was opened with, or empty. */
export const setupToken = (): string => token;

/** Drops the token once setup is done or it's known to be wrong. */
export function forgetSetupToken(): void {
  token = "";
}
