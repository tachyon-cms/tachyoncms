import { t } from "#lib/i18n/t.ts";

/** What each rich text feature is called, as the editor and the builder name it. */
export const featureLabel: Record<string, () => string> = {
  bold: () => t("richtext.feature.bold"),
  italic: () => t("richtext.feature.italic"),
  underline: () => t("richtext.feature.underline"),
  strike: () => t("richtext.feature.strike"),
  subscript: () => t("richtext.feature.subscript"),
  superscript: () => t("richtext.feature.superscript"),
  code: () => t("richtext.feature.code"),
  link: () => t("richtext.feature.link"),
  heading: () => t("richtext.feature.heading"),
  bulletList: () => t("richtext.feature.bulletList"),
  orderedList: () => t("richtext.feature.orderedList"),
  taskList: () => t("richtext.feature.taskList"),
  blockquote: () => t("richtext.feature.blockquote"),
  horizontalRule: () => t("richtext.feature.horizontalRule"),
  hardBreak: () => t("richtext.feature.hardBreak"),
  table: () => t("richtext.feature.table"),
  codeBlock: () => t("richtext.feature.codeBlock"),
  relationship: () => t("richtext.feature.relationship"),
  block: () => t("richtext.feature.block"),
  upload: () => t("richtext.feature.upload"),
};
