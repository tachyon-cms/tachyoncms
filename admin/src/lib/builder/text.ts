// The builder's text, added when a builder module loads: imported first by each that calls t().
import builder from "#lib/i18n/builder.json";
import { addText, LOCALE } from "#lib/i18n/t.ts";

addText(builder);

/** When a job was queued, as the running-change lines say it: "10:42 AM". */
export const startedAt = (iso: string): string => new Date(iso).toLocaleTimeString(LOCALE, { hour: "numeric", minute: "2-digit" });
