<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import Field from "./Field.svelte";
  import { adminOf, type FieldProps } from "./props.ts";

  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  // Only a web address gets a link: `javascript:` and the like never become one.
  const href = $derived.by(() => {
    const u = typeof value === "string" ? URL.parse(value) : null;
    return u && (u.protocol === "http:" || u.protocol === "https:") ? u.href : undefined;
  });
</script>

<Field {field} {errors} {readOnly} {compact}>
  {#snippet children(a)}
    <input
      {...a}
      type="url"
      readonly={readOnly}
      placeholder={adminOf(field).placeholder}
      value={typeof value === "string" ? value : ""}
      oninput={(e) => (value = e.currentTarget.value || null)}
    />
  {/snippet}
  {#snippet after()}
    {#if href && !compact}
      <!-- A web address elsewhere, not an admin route. -->
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
      <a class="open" {href} target="_blank" rel="noopener noreferrer">{t("fields.url.open")}<span class="vh">{t("fields.newTab")}</span></a>
    {/if}
  {/snippet}
</Field>

<style>
  .open {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
    white-space: nowrap;
  }
</style>
