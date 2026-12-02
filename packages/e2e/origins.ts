/** The admin and API, as `serverURL` names it: a path and a trailing slash still match. */
export const ADMIN = "http://127.0.0.1:4310";
export const SITE = "http://127.0.0.1:4311";
/** Any origin other than the admin's. */
export const EVIL = "http://127.0.0.1:4312";

/** The draft as stored, which each page renders first. */
export const STORED: Record<string, unknown> = { id: "p1", title: "Stored title", author: "a1" };
