<script lang="ts">
  import Field from "./Field.svelte";
  import Fields from "./Fields.svelte";
  import type { FieldProps } from "./props.ts";

  let { field, path, value = $bindable(), readOnly, errors }: FieldProps = $props();
  const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
  // A group never written reads as absent; its leaves need an object to land in. An empty
  // one changes nothing a save sends, which compares leaf by leaf.
  $effect.pre(() => {
    if (!isObj(value)) value = {};
  });
</script>

<Field {field} {errors} {readOnly} layout="fieldset">
  {#if isObj(value)}
    <div class="inner"><Fields fields={field.fields ?? []} {path} {readOnly} bind:value /></div>
  {/if}
</Field>

<style>
  .inner {
    margin-top: 0.5rem;
    padding: 1rem 1rem 0;
    border-left: 2px solid var(--c-line);
  }
</style>
