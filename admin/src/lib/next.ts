/** Where to go after sign-in: `raw` when it's an admin page on this origin, else the dashboard.
 * Anything else would make the sign-in page an open redirect. */
export function safeNext(raw: string | null, origin: string): string {
  if (!raw || raw.includes("\\")) return "/admin/";
  let url: URL;
  try {
    url = new URL(raw, origin);
  } catch {
    return "/admin/";
  }
  if (url.origin !== origin || !url.pathname.startsWith("/admin/")) return "/admin/";
  return url.pathname + url.search + url.hash;
}
