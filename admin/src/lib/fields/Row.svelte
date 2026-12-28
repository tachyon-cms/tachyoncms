<script lang="ts">
  import { sizeOf } from "#lib/schema/width.ts";
  import { conditionHolds } from "#lib/form/conditions.ts";
  import Fields from "./Fields.svelte";
  import { adminOf, type FieldProps, formContext, listsHere } from "./props.ts";
  import { editorFor } from "./registry.ts";

  let { field, path, value = $bindable(), readOnly }: FieldProps = $props();
  const fields = $derived(field.fields ?? []);
  const context = formContext();
  const lists = listsHere();
  // One column per child drawn (a hidden one takes none), each its `admin.width` or an equal share; `minmax(0, …)` lets
  // the widths give way to the gaps rather than overflow.
  const cols = $derived(
    fields
      .filter((f) => editorFor(f) && conditionHolds(f, lists(), context.doc?.()))
      .map((f) => `minmax(0, ${sizeOf(adminOf(f).width) ?? "1fr"})`)
      .join(" "),
  );
</script>

<div class="row" style:--cols={cols}>
  <Fields {fields} {path} {readOnly} bind:value />
</div>

<style>
  .row {
    display: grid;
    grid-template-columns: var(--cols);
    gap: 0 1rem;
    align-items: start;
  }
  /* The child's width is its column here, not also a limit inside it, whatever frames it. */
  .row > :global(*),
  .row > :global(.at) > :global(*),
  .row > :global([data-frame]) > :global(*),
  .row > :global([data-frame]) > :global(.at) > :global(*) {
    max-width: none !important;
  }
  @media (width < 600px) {
    .row {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
