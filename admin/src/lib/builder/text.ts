// The builder's text, added when a builder module loads: imported first by each that calls t().
import builder from "#lib/i18n/builder.json";
import { addText } from "#lib/i18n/t.ts";

addText(builder);
