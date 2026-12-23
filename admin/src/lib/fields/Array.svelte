<script lang="ts">
  import { withoutLocked } from "#lib/form/locks.ts";
  import { t } from "#lib/i18n/t.ts";
  import { copyRow, newRow } from "#lib/schema/blocks.ts";
  import { type FieldProps, formContext, lockedAt } from "./props.ts";
  import Rows from "./Rows.svelte";

  // An array field (D14b): rows of the same fields, each headed by its place.
  let { field, path, value = $bindable(), readOnly, errors }: FieldProps = $props();
  const form = formContext();
  const fields = $derived(field.fields ?? []);
  const rowName = (_: unknown, i: number) => t("rows.row", { n: i + 1 });
</script>

<Rows {field} {path} bind:value {readOnly} {errors} fieldsOf={() => fields} titleOf={rowName} nameOf={rowName} copy={(row) => copyRow(row, fields, false, form.schemas)}>
  {#snippet add(insert, full, note)}
    <button type="button" class="add" disabled={full} aria-describedby={full ? note : undefined} onclick={() => insert(withoutLocked(fields, newRow(fields, form.schemas), path, (p) => lockedAt(form, field, p), form.schemas))}>{t("rows.addRow")}</button>
  {/snippet}
</Rows>
