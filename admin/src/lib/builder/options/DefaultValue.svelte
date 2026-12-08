<script lang="ts" module>
  import "#lib/builder/text.ts";
  import type { Field } from "#lib/session.svelte.ts";

  // The kinds holding one stored value their own editor can fill. Links get theirs in step 14.
  const KINDS = ["text", "textarea", "number", "boolean", "checkbox", "date", "email", "url", "select", "radio", "code", "json", "point", "slug"];
  /** Whether `f` takes a default here: a stored scalar (a virtual reads its value instead). */
  export const takesDefault = (f: Field) => KINDS.includes(f.type) && typeof f.virtual !== "string";
</script>

<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import type { Draft } from "../draft.svelte.ts";

  // Default value (D8): the kind's own step 1 editor, labelled as the field is, bound to
  // `default`. Emptied, the key goes; an unticked Yes / No is no default too.
  let { draft, field, stored, heading }: { draft: Draft; field: Field; stored: Field | undefined; heading: string } = $props();
  const radio = $derived(field.type === "radio");
  // What the editor sees: the field without what would hide, lock or require it. A radio gets
  // a None to go back to no default.
  const shown = $derived.by((): Field => {
    const rest: Field = { ...field };
    for (const k of ["required", "admin", "default", "unique", "filterable", "access"]) delete rest[k];
    const placeholder = (field.admin as Record<string, unknown> | undefined)?.placeholder;
    const options = radio ? [{ value: "", label: t("fields.select.none") }, ...((field.options ?? []) as unknown[])] : field.options;
    return { ...rest, ...(options ? { options } : {}), ...(placeholder ? { admin: { placeholder } } : {}) };
  });
  const Editor = $derived(editorFor(shown));
  // An unticked Yes / No is no default, unless No is what's stored.
  const fallback = $derived((field.type === "boolean" || field.type === "checkbox") && stored?.default !== false ? false : undefined);
  const get = () => (radio ? (field.default ?? "") : field.default);
  // The editor's control is described by the section's heading too: its label is the field's.
  let box = $state<HTMLElement>();
  $effect(() => {
    void shown;
    for (const el of box?.querySelectorAll("input, select, textarea") ?? []) {
      const ids = (el.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean);
      if (!ids.includes(heading)) el.setAttribute("aria-describedby", [heading, ...ids].join(" "));
    }
  });
  function put(v: unknown) {
    const empty = v === null || v === "" || (Array.isArray(v) && v.length === 0);
    draft.set(field, "default", empty ? undefined : v, fallback);
  }
</script>

<!-- A new shape gives a new editor, which keeps no text typed for the old one. -->
{#key `${field.type}/${field.hasMany}/${field.dateOnly}/${field.multiple}`}
  {#if Editor}
    <div class="editor" bind:this={box}>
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
</style>
