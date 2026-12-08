<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";

  // Advanced (D8): a field's access rules, read-only until users and roles edit them (R4). Step
  // 14 adds Value from linked content here.
  let { field }: { field: Field } = $props();
  const rules = $derived(Object.keys((field.access ?? {}) as object).join(", "));
</script>

{#if rules}
  <p class="rules"><span>{t("builder.settings.access")}</span> {t("builder.settings.accessRules", { rules })}</p>
{/if}

<style>
  .rules {
    margin: 0;
  }
  span {
    font-weight: 600;
  }
</style>
