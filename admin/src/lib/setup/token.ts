// The setup token from the link the server logs, `/admin/setup?token=…`: held in memory
// only, never stored, and taken out of the address bar before the router starts, so it isn't
// left in history, a bookmark or a screenshot.
let token = "";

/** Takes `?token=` off a setup address in place. The client hook's `init` calls it, before
 * the router reads the address or writes its own history entry. */
export function takeSetupToken(): void {
  const url = new URL(location.href);
  const sent = url.searchParams.get("token");
  if (sent === null || !/^\/admin\/setup\/?$/.test(url.pathname)) return;
  token = sent;
  url.searchParams.delete("token");
  history.replaceState(history.state, "", url);
}

/** The token the page was opened with, or empty. */
export const setupToken = (): string => token;

/** Drops the token once setup is done or it's known to be wrong. */
export function forgetSetupToken(): void {
  token = "";
}
