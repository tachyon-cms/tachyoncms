<script lang="ts">
  import { sizeOf } from "#lib/schema/width.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import Fields from "./Fields.svelte";
  import { adminOf, type FieldProps, formContext } from "./props.ts";

  let { field, path, value = $bindable(), readOnly }: FieldProps = $props();
  const id = $props.id();
  // svelte-ignore state_referenced_locally
  let open = $state(!field.initiallyCollapsed);
  const context = formContext();
  // The form asks it to open, to show an error or focus a field inside.
  $effect.pre(() => {
    if (context.open?.has(field)) open = true;
  });
</script>

<div class="collapsible" style:max-width={sizeOf(adminOf(field).width)}>
  <button type="button" aria-expanded={open} aria-controls="{id}-body" onclick={() => (open = !open)}>
    <span class="chevron" aria-hidden="true">{open ? "▾" : "▸"}</span>{fieldLabel(field)}
  </button>
  <!-- Hidden, not removed: an editor holding something it couldn't read must stay to say so. -->
  <div id="{id}-body" class="body" hidden={!open}>
    <Fields fields={field.fields ?? []} {path} {readOnly} bind:value />
  </div>
</div>

<style>
  .collapsible {
    margin: 0 0 1.25rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  button {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    width: 100%;
    min-height: 2.75rem;
    padding: 0.5rem 1rem;
    border: 0;
    border-radius: 8px;
    background: none;
    color: var(--c-text);
    font: inherit;
    font-weight: 600;
    text-align: left;
    cursor: pointer;
  }
  .chevron {
    width: 1em;
  }
  .body {
    padding: 0.25rem 1rem 0;
  }
</style>
