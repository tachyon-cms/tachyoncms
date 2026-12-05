<script lang="ts">
  import Field from "./Field.svelte";
  import { adminOf, grow, type FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const max = $derived(field.maxLength as number | undefined);
  // Code points, as the server counts.
  const note = $derived(max != null ? `${[...(typeof value === "string" ? value : "")].length} / ${max}` : undefined);
</script>

<Field {field} {errors} {readOnly} {compact} {note}>
  {#snippet children(a)}
    <textarea
      {...a}
      use:grow
      rows="3"
      readonly={readOnly}
      placeholder={adminOf(field).placeholder}
      value={typeof value === "string" ? value : ""}
      oninput={(e) => (value = e.currentTarget.value || null)}
    ></textarea>
  {/snippet}
</Field>
