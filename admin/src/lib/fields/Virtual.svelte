<script lang="ts">
  import Field from "./Field.svelte";
  import type { FieldProps } from "./props.ts";

  // A virtual field is read through a relationship, never stored: its value as read, as text.
  let { field, value, errors, compact }: FieldProps = $props();
  const text = $derived(value == null ? "" : typeof value === "object" ? JSON.stringify(value) : String(value));
</script>

<Field {field} {errors} readOnly {compact}>
  {#snippet children(a)}
    <input {...a} type="text" readonly value={text} />
  {/snippet}
</Field>
