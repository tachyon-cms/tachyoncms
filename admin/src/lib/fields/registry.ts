import type { Component } from "svelte";
import type { Field } from "#lib/session.svelte.ts";
import ArrayField from "./Array.svelte";
import Blocks from "./Blocks.svelte";
import Checkbox from "./Checkbox.svelte";
import Code from "./Code.svelte";
import Collapsible from "./Collapsible.svelte";
import DateField from "./Date.svelte";
import Email from "./Email.svelte";
import Group from "./Group.svelte";
import Join from "./Join.svelte";
import Json from "./Json.svelte";
import NumberField from "./Number.svelte";
import Point from "./Point.svelte";
import { adminOf, type FieldProps } from "./props.ts";
import Radio from "./Radio.svelte";
import Relationship from "./Relationship.svelte";
import RichText from "./RichText.svelte";
import Row from "./Row.svelte";
import Select from "./Select.svelte";
import Slug from "./Slug.svelte";
import Tabs from "./Tabs.svelte";
import Text from "./Text.svelte";
import Textarea from "./Textarea.svelte";
import Url from "./Url.svelte";
import Virtual from "./Virtual.svelte";

export type { FieldProps };

/** The editor for each field `type` (D12). Later steps and plugins add theirs here. */
export const registry: Record<string, Component<FieldProps>> = {
  text: Text,
  textarea: Textarea,
  number: NumberField,
  boolean: Checkbox,
  checkbox: Checkbox,
  date: DateField as Component<FieldProps>,
  email: Email,
  url: Url,
  select: Select,
  radio: Radio,
  code: Code,
  json: Json,
  point: Point,
  slug: Slug,
  group: Group,
  row: Row,
  collapsible: Collapsible,
  tabs: Tabs,
  array: ArrayField,
  blocks: Blocks,
  relationship: Relationship,
  richText: RichText,
  upload: Relationship,
  join: Join,
};

/** What edits `field`: nothing for `admin.hidden`; a virtual field's value as read; else its
 * kind's, when one is registered. */
export function editorFor(field: Field): Component<FieldProps> | undefined {
  if (adminOf(field).hidden) return undefined;
  if (field.virtual) return Virtual;
  return registry[field.type];
}
