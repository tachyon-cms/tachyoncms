<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import Field from "./Field.svelte";
  import { adminOf, formContext, type FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const form = formContext();
  const from = $derived(typeof field.from === "string" ? form.fields.find((f) => f.name === field.from) : undefined);
  // The server makes the slug from `from` on create, and only when none is sent (R23).
  const hint = $derived(
    form.mode === "create" && from && !value ? t("fields.slug.fromHint", { label: fieldLabel(from) }) : undefined,
  );
</script>

<Field {field} {errors} {readOnly} {compact} note={hint}>
  {#snippet children(a)}
    <input
      {...a}
      type="text"
      autocapitalize="off"
      spellcheck="false"
      readonly={readOnly}
      placeholder={adminOf(field).placeholder}
      value={typeof value === "string" ? value : ""}
      oninput={(e) => (value = e.currentTarget.value || undefined)}
    />
  {/snippet}
</Field>
