<script lang="ts" module>
  /** One file waiting for its details, and what's typed for it. */
  export type Pending = { key: number; file: File; values: Record<string, unknown>; errors: Record<string, string[]> };
</script>

<script lang="ts">
  import { tick } from "svelte";
  import { editorFor } from "#lib/fields/registry.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";

  // The small form each file gets before it uploads, for the required fields with no
  // default (an alt text, say), as the reference's bulk upload asks for them.
  let {
    fields,
    items = $bindable(),
    onupload,
    oncancel,
  }: { fields: Field[]; items: Pending[]; onupload: () => void; oncancel: () => void } = $props();
  const id = $props.id();
  let section = $state<HTMLElement>();

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    let ok = true;
    for (const item of items) {
      item.errors = {};
      for (const f of fields) {
        const message = clientCheck(f, item.values[f.name!], { draft: false });
        if (message) {
          item.errors[f.name!] = [message];
          ok = false;
        }
      }
    }
    if (ok) return onupload();
    await tick();
    section?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus();
  }
</script>

<!-- A region by role, not a <section>: axe on a labelled <section> here crashes Firefox under Playwright. -->
<div class="details" role="region" bind:this={section} aria-labelledby="{id}-title">
  <h2 id="{id}-title">{t("media.details", { count: items.length })}</h2>
  <form novalidate onsubmit={submit}>
    {#each items as item (item.key)}
      <fieldset>
        <legend>{item.file.name}</legend>
        {#each fields as f (f.name)}
          {@const Editor = editorFor(f)!}
          <Editor
            field={f}
            path={f.name!}
            bind:value={item.values[f.name!]}
            readOnly={false}
            errors={item.errors[f.name!] ?? []}
            access={{ create: true, update: true }}
          />
        {/each}
      </fieldset>
    {/each}
    <div class="actions">
      <button type="submit" class="primary">{t("media.uploadCount", { count: items.length })}</button>
      <button type="button" onclick={oncancel}>{t("media.discard")}</button>
    </div>
  </form>
</div>

<style>
  .details {
    margin: 0 0 1.25rem;
    padding: 1rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1.125rem;
  }
  fieldset {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem 0;
    border: 1px solid var(--c-line);
    border-radius: 6px;
    min-width: 0;
  }
  legend {
    padding: 0 0.25rem;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
</style>
