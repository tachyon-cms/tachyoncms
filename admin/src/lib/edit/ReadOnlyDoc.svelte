<script lang="ts">
  // A document drawn as the edit screen draws it, every field read only, sending nothing (P1):
  // a trashed document (D1), and History's versions. No save, autosave or leave guard.
  import { setContext, type Snippet } from "svelte";
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import Fields from "#lib/fields/Fields.svelte";
  import { isLayout, prune, splitSidebar } from "#lib/fields/layout.ts";
  import { FORM, type FormContext } from "#lib/fields/props.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { conditionHolds } from "#lib/form/conditions.ts";
  import { createForm } from "#lib/form/form.svelte.ts";
  import { session, type Field, type SchemaEntry } from "#lib/session.svelte.ts";

  let { entry, data, children }: { entry: SchemaEntry; data: Record<string, unknown>; children?: Snippet } = $props();

  // No field may be written, so the form never counts as changed.
  const fieldsAllRead = {};
  // svelte-ignore state_referenced_locally (a new document mounts a new view)
  const form = createForm(entry, data, "edit", () => session.schemas, fieldsAllRead);
  const context: FormContext = {
    mode: "edit",
    links: form.links,
    // svelte-ignore state_referenced_locally
    fields: entry.schema.fields,
    get schemas() {
      return session.schemas;
    },
    invalid: new SvelteMap(),
    open: new SvelteSet(),
    fieldState: () => ({ readOnly: true, errors: [], access: { create: false, update: false } }),
    doc: () => form.values,
  };
  setContext(FORM, context);

  // What the caller may read, as the create screen asks it: the collection's field answers.
  const answers = $derived((entry.schema.kind === "global" ? session.access?.globals : session.access?.collections)?.[entry.schema.slug]?.fields);
  const shown = (f: Field, path: string) => !!editorFor(f) && (isLayout(f) || (!!f.name && answers?.[path]?.read === true));
  const columns = $derived(splitSidebar(prune(entry.schema.fields, shown, session.schemas)));
</script>

<!-- The edit screen's columns (forms.css), so a document reads the same here as where it's
     edited; a box handed in takes the publish box's place. -->
<div class="doc-columns">
  <div><Fields fields={columns.main} path="" readOnly bind:value={form.values} /></div>
  <div class="doc-side">
    {@render children?.()}
    {#each columns.sidebar as f, i (i)}
      {#if conditionHolds(f, [], form.values)}
        <section class="sidebox"><Fields fields={[f]} path="" readOnly bind:value={form.values} /></section>
      {/if}
    {/each}
  </div>
</div>
