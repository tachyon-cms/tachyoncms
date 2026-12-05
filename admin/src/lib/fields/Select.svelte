<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import Combobox from "#lib/ui/Combobox.svelte";
  import Chips from "./Chips.svelte";
  import Field from "./Field.svelte";
  import { optionsOf, type FieldProps } from "./props.ts";

  // Single: a native select, with an empty choice unless one is required. Multiple: a checkbox
  // list up to 8 options, else a combobox with chips (D14). Labels shown, values stored.
  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const options = $derived(optionsOf(field));
  const labelFor = (v: unknown) => options.find((o) => o.value === v)?.label ?? String(v);
  const chosen = $derived(Array.isArray(value) ? (value as string[]) : []);
  const many = $derived(!!field.multiple && options.length > 8);
  const toggle = (v: string, on: boolean) => (value = on ? options.map((o) => o.value).filter((x) => x === v || chosen.includes(x)) : chosen.filter((x) => x !== v));
</script>

{#if field.multiple && !many && !readOnly}
  <Field {field} {errors} {readOnly} {compact} layout="fieldset">
    {#snippet children(a)}
      <ul class="checks">
        {#each options as o, i (o.value)}
          <li>
            <input id="{a.id}-{i}" type="checkbox" checked={chosen.includes(o.value)} onchange={(e) => toggle(o.value, e.currentTarget.checked)} />
            <label for="{a.id}-{i}">{o.label}</label>
          </li>
        {/each}
      </ul>
    {/snippet}
  </Field>
{:else}
  <Field {field} {errors} {readOnly} {compact}>
    {#snippet children(a)}
      {#if readOnly}
        <!-- A select can't be read-only, so the choice shows as text that can still be focused. -->
        <input {...a} type="text" readonly value={field.multiple ? chosen.map(labelFor).join(", ") : value == null ? "" : labelFor(value)} />
      {:else if many}
        <Chips {a} items={chosen} labels={chosen.map(labelFor)} readOnly={false} onremove={(i) => (value = chosen.toSpliced(i, 1))}>
          <Combobox
            {...a}
            multiple
            search={async (q) => options.filter((o) => !chosen.includes(o.value) && o.label.toLowerCase().includes(q.trim().toLowerCase()))}
            onpick={(o) => (value = [...chosen, o.value])}
          />
        </Chips>
      {:else}
        <select {...a} onchange={(e) => (value = e.currentTarget.value === "" ? null : e.currentTarget.value)}>
          {#if !field.required || value == null}<option value="" selected={value == null}>{t("fields.select.none")}</option>{/if}
          {#each options as o (o.value)}
            <option value={o.value} selected={o.value === value}>{o.label}</option>
          {/each}
        </select>
      {/if}
    {/snippet}
  </Field>
{/if}

<style>
  .checks {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .checks li {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    min-height: 2rem;
  }
  .checks input {
    width: 1.25rem;
    height: 1.25rem;
    margin: 0;
  }
  .checks label {
    margin: 0;
    font-weight: 400;
  }
</style>
