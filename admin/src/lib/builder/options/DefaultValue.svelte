<script lang="ts" module>
  import "#lib/builder/text.ts";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import type { Field, Schema } from "#lib/session.svelte.ts";

  // The kinds holding one stored value their own editor can fill. Links get theirs in step 14.
  const KINDS = ["text", "textarea", "number", "boolean", "checkbox", "date", "email", "url", "select", "radio", "code", "json", "point", "slug"];
  /** Whether `f` takes a default here: a stored scalar (a virtual reads its value instead). */
  export const takesDefault = (f: Field) => KINDS.includes(f.type) && typeof f.virtual !== "string";

  // D8a: the default the server fills with whoever creates the document, and the two rule sets
  // the builder writes with it (R4 leaves any other rules as stored).
  export const CALLER = "$user.id";
  const PRESETS = {
    admins: { create: false, update: false },
    editors: { create: { role: "editor" }, update: { role: "editor" } },
  };
  type Preset = keyof typeof PRESETS;
  /** Which preset `f`'s rules are, if they're one. */
  export const presetOf = (f: Field | undefined): Preset | undefined =>
    (Object.keys(PRESETS) as Preset[]).find((k) => canonicalJson(f?.access) === canonicalJson(PRESETS[k]));
  /** Whether "The person who creates it" shows for `f` in `schema` (`top`: at the document's
   * own level), as the server takes `$user.id`: a top-level relationship to one user, without
   * `filterOptions`, not on a global or on users. A field already holding it always shows it;
   * one with a default or rules of its own doesn't get it offered over them. */
  export function takesCaller(schema: Schema, f: Field, top: boolean): boolean {
    const fits =
      top && schema.kind !== "global" && schema.slug !== "users" && f.type === "relationship" && f.relationTo === "users" && f.hasMany !== true;
    return fits && f.filterOptions == null && typeof f.virtual !== "string" && (f.default === CALLER || (f.default == null && (f.access == null || !!presetOf(f))));
  }
</script>

<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "./Check.svelte";

  // Default value (D8): the kind's own step 1 editor, labelled as the field is, bound to
  // `default`. Emptied, the key goes; an unticked Yes / No is no default too.
  let { draft, field, stored, heading, caller }: { draft: Draft; field: Field; stored: Field | undefined; heading: string; caller: boolean } = $props();
  const uid = $props.id();
  const preset = $derived(presetOf(field));
  // Off takes only the default: the rules stay, so who may set the field never widens unseen.
  // On keeps a preset already there, else takes the stored one back, else only Admins.
  function setCaller(on: boolean) {
    draft.set(field, "default", on ? CALLER : undefined);
    if (on && !preset) draft.set(field, "access", structuredClone(PRESETS[(stored?.default === CALLER && presetOf(stored)) || "admins"]));
  }
  const radio = $derived(field.type === "radio");
  // What the editor sees: the field without what would hide, lock or require it. A radio gets
  // a None to go back to no default.
  const shown = $derived.by((): Field => {
    const rest: Field = { ...field };
    for (const k of ["required", "admin", "default", "unique", "filterable", "access"]) delete rest[k];
    const placeholder = (field.admin as Record<string, unknown> | undefined)?.placeholder;
    // Choices sharing a value (flagged on the row until fixed) show once: the editor keys by
    // value. A radio's None is the empty value.
    const all = (field.options ?? []) as unknown[];
    const values = all.map((o) => (typeof o === "object" && o !== null ? (o as { value: unknown }).value : o));
    const own = all.filter((_, i) => values.indexOf(values[i]) === i && !(radio && values[i] === ""));
    const options = radio ? [{ value: "", label: t("fields.select.none") }, ...own] : field.options && own;
    return { ...rest, ...(options ? { options } : {}), ...(placeholder ? { admin: { placeholder } } : {}) };
  });
  const Editor = $derived(editorFor(shown));
  // An unticked Yes / No is no default, unless No is what's stored.
  const fallback = $derived((field.type === "boolean" || field.type === "checkbox") && stored?.default !== false ? false : undefined);
  const get = () => (radio ? (field.default ?? "") : field.default);
  function put(v: unknown) {
    const empty = v === null || v === "" || (Array.isArray(v) && v.length === 0);
    draft.set(field, "default", empty ? undefined : v, fallback);
  }
</script>

{#if caller}
  <div class="editor" role="group" aria-labelledby={heading}>
    {#if field.default === CALLER && !preset}
      <!-- Rules of its own are kept as stored (R4). -->
      <p>{t("builder.settings.caller")}</p>
      <p>{t("builder.settings.accessRules", { rules: Object.keys((field.access ?? {}) as object).join(", ") })}</p>
    {:else}
      <Check label={t("builder.settings.caller")} checked={field.default === CALLER} onchange={setCaller} />
      {#if field.default === CALLER}
        <div class="presets" role="radiogroup" aria-label={t("builder.settings.caller")}>
          {#each [["admins", t("builder.settings.callerAdmins")], ["editors", t("builder.settings.callerEditors")]] as [k, label] (k)}
            <label class="check">
              <input type="radio" name="{uid}-preset" checked={preset === k} onchange={() => draft.set(field, "access", structuredClone(PRESETS[k as Preset]))} />
              {label}
            </label>
          {/each}
        </div>
      {/if}
    {/if}
  </div>
{/if}
<!-- A new shape gives a new editor, which keeps no text typed for the old one. -->
{#key `${field.type}/${field.hasMany}/${field.dateOnly}/${field.multiple}`}
  {#if Editor && !caller}
    <!-- Named by the section's heading: the editor's own label is the field's. -->
    <div class="editor" role="group" aria-labelledby={heading}>
      <Editor field={shown} path="default" bind:value={get, put} readOnly={false} errors={[]} access={{ create: true, update: true }} />
    </div>
  {/if}
{/key}

<style>
  .editor {
    max-width: 32rem;
  }
  /* The editor's own frame spaces it for a form; here the section does. */
  .editor > :global(:first-child) {
    margin-block: 0;
  }
  .editor p {
    margin: 0 0 0.25rem;
  }
  .presets {
    display: grid;
    gap: 0.5rem;
    margin: 0.5rem 0 0 1.625rem;
  }
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: flex-start;
    min-height: 1.5rem;
    margin: 0;
    font-weight: 400;
  }
  .check input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0.1875rem 0 0;
  }
</style>
