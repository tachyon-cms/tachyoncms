// The delete's text (D16), kept out of builder.json so the builder route doesn't carry it:
// only Settings' Danger zone and the delete dialog load it, after text.ts.
import deleting from "#lib/i18n/builder-delete.json";
import { addText } from "#lib/i18n/t.ts";

addText(deleting);
