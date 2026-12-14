/** Whether `stored` holds everything that was `sent`: each sent value equal, deep, with extra
 * keys the server filled in (upload and size defaults, `maxVersions`) allowed. */
export function storedAsSent(sent: unknown, stored: unknown): boolean {
  const obj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
  if (Array.isArray(sent)) return Array.isArray(stored) && sent.length === stored.length && sent.every((v, i) => storedAsSent(v, stored[i]));
  if (obj(sent)) return obj(stored) && Object.entries(sent).every(([k, v]) => storedAsSent(v, stored[k]));
  return sent === stored;
}
