<script lang="ts">
  import Field from "./Field.svelte";
  import { adminOf, type FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
</script>

<Field {field} {errors} {readOnly} {compact}>
  {#snippet children(a)}
    <input
      {...a}
      type="email"
      autocomplete="off"
      readonly={readOnly}
      placeholder={adminOf(field).placeholder}
      value={typeof value === "string" ? value : ""}
      oninput={(e) => (value = e.currentTarget.value || null)}
    />
  {/snippet}
</Field>
