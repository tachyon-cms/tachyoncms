// The trash text, added when a trash module loads: imported first by each that calls t().
import trash from "#lib/i18n/trash.json";
import { addText } from "#lib/i18n/t.ts";

addText(trash);
