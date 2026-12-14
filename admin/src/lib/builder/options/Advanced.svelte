<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import type { Draft } from "../draft.svelte.ts";
  import VirtualOptions from "./VirtualOptions.svelte";

  // Advanced (D8): Value from linked content (`virtual`, D8c), and a field's access rules, kept
  // as stored until users and roles edit them (R4).
  let { draft, field, virtual }: { draft: Draft; field: Field; virtual: boolean } = $props();
  const rules = $derived(Object.keys((field.access ?? {}) as object).join(", "));
</script>

{#if virtual}
  <VirtualOptions {draft} {field} />
{/if}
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
