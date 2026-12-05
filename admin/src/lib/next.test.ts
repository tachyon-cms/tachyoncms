import { expect, test } from "vitest";
import { safeNext } from "./next.ts";

const origin = "https://cms.test";

test.each([
  ["/admin/x/", "/admin/x/"],
  ["/admin/collections/posts/?page=2#top", "/admin/collections/posts/?page=2#top"],
  ["https://evil.test/admin/", "/admin/"],
  ["/admin\\..\\x", "/admin/"],
  ["//evil.test/admin/", "/admin/"],
  ["/api/x", "/admin/"],
  ["/admin", "/admin/"],
  ["/admin/../api/x", "/admin/"],
  ["javascript:alert(1)", "/admin/"],
  ["", "/admin/"],
  [null, "/admin/"],
])("safeNext(%s) → %s", (raw, want) => expect(safeNext(raw, origin)).toBe(want));
