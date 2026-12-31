import "./text.ts";
import { t } from "#lib/i18n/t.ts";
import type { Version } from "./versions.ts";

/** Who made `v`, as History names them (D4, P18). `me` is the signed-in user's id. */
export function author(v: Version, me: string | undefined): string {
  const name = v.createdByName?.trim();
  if (me !== undefined && v.createdBy === me) return t("history.you");
  if (v.createdByGone) return name ? t("history.deletedName", { name }) : t("history.deletedUser");
  return name || t("history.someone");
}
