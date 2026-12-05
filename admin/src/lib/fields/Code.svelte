<script lang="ts">
  import Field from "./Field.svelte";
  import { adminOf, type FieldProps } from "./props.ts";

  // Tab leaves the box as everywhere else, so the keyboard is never trapped (D14).
  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
</script>

<Field {field} {errors} {readOnly} {compact} note={typeof field.language === "string" ? field.language : undefined}>
  {#snippet children(a)}
    <textarea
      {...a}
      class="mono"
      rows="6"
      spellcheck="false"
      autocapitalize="off"
      readonly={readOnly}
      placeholder={adminOf(field).placeholder}
      value={typeof value === "string" ? value : ""}
      oninput={(e) => (value = e.currentTarget.value || null)}
    ></textarea>
  {/snippet}
</Field>
