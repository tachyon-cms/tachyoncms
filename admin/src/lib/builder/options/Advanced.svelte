<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";

  // Advanced (D8): a field's access rules, kept as stored until users and roles edit them (R4).
  // Step 14 adds Value from linked content here.
  let { field }: { field: Field } = $props();
  const rules = $derived(Object.keys((field.access ?? {}) as object).join(", "));
</script>

{#if rules}
  <dl>
    <dt>{t("builder.settings.access")}</dt>
    <dd>{t("builder.settings.accessRules", { rules })}</dd>
  </dl>
{/if}

<style>
  dl {
    display: grid;
    gap: 0.25rem;
    margin: 0;
  }
  dt {
    font-weight: 600;
  }
  dd {
    margin: 0;
  }
</style>
