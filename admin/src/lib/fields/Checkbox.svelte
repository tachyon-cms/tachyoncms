<script lang="ts">
  import Field from "./Field.svelte";
  import type { FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
</script>

<Field {field} {errors} {readOnly} {compact} layout="inline">
  {#snippet children(a)}
    <!-- Read-only stays focusable, so a click is refused rather than the box disabled. -->
    <input
      {...a}
      type="checkbox"
      checked={value === true}
      onclick={(e) => readOnly && e.preventDefault()}
      onchange={(e) => (value = e.currentTarget.checked)}
    />
  {/snippet}
</Field>
