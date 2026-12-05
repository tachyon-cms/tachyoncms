<script lang="ts">
  import Chips from "./Chips.svelte";
  import Field from "./Field.svelte";
  import { adminOf, type FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const max = $derived(field.maxLength as number | undefined);
  // Characters as the server counts them: code points, so an emoji is one.
  const note = $derived(max != null && !field.hasMany ? `${[...(typeof value === "string" ? value : "")].length} / ${max}` : undefined);
  const list = $derived(Array.isArray(value) ? (value as string[]) : []);
</script>

<Field {field} {errors} {readOnly} {compact} {note}>
  {#snippet children(a)}
    {#if field.hasMany}
      <Chips
        {a}
        {readOnly}
        placeholder={adminOf(field).placeholder}
        items={list}
        onadd={(text) => {
          value = [...list, text];
          return true;
        }}
        onremove={(i) => (value = list.toSpliced(i, 1))}
      />
    {:else}
      <input
        {...a}
        type="text"
        readonly={readOnly}
        placeholder={adminOf(field).placeholder}
        value={typeof value === "string" ? value : ""}
        oninput={(e) => (value = e.currentTarget.value || null)}
      />
    {/if}
  {/snippet}
</Field>
