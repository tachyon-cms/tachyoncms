<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import Field from "./Field.svelte";
  import { formContext, type FieldProps } from "./props.ts";

  // A `$user.id` field (F-C3): the server fills it with whoever creates the document, so a new
  // one says so and nothing is sent. Afterwards it names the stored user.
  // shortcut: read-only on edit too; the relationship editor (15.1) takes the edit case, where
  // the field's own access allows a change.
  let { field, value, errors, compact }: FieldProps = $props();
  const form = formContext();
  const text = $derived(
    form.mode === "create" ? t("fields.userDefault") : typeof value === "string" ? (form.links.get(`users:${value}`)?.title ?? t("fields.aUser")) : "",
  );
</script>

<Field {field} {errors} readOnly {compact}>
  {#snippet children(a)}
    <input {...a} type="text" readonly value={text} />
  {/snippet}
</Field>
