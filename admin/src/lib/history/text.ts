// The history text, added when a history module loads: imported first by each that calls t().
import history from "#lib/i18n/history.json";
import { addText } from "#lib/i18n/t.ts";

addText(history);
