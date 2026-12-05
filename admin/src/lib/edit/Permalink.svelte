<script lang="ts">
  // The permalink line under the title (D15, R29): the path only, not a link, since the
  // site's own address is server config the admin doesn't read.
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { fillUrl } from "./permalink.ts";

  let {
    fields,
    url,
    values,
    onedit,
  }: { fields: Field[]; url: string; values: Record<string, unknown>; onedit?: () => void } = $props();
  const path = $derived(fillUrl(fields, url, values));
</script>

<p class="permalink">
  {t("permalink.label")}
  {#if path}<span class="path">{path}</span>{:else}{t("permalink.pending")}{/if}
  {#if onedit}
    <button type="button" aria-label={t("permalink.editLabel")} onclick={onedit}>{t("permalink.edit")}</button>
  {/if}
</p>

<style>
  .permalink {
    /* Clear of the next field's label, so the line reads as the title's, not the slug's. */
    margin: 0.5rem 0 1.25rem;
    color: var(--c-muted);
    font-size: 0.875rem;
    overflow-wrap: anywhere;
  }
  .path {
    color: var(--c-text);
    font-family: var(--font-mono);
  }
  button {
    min-height: 1.5rem;
    margin-left: 0.25rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
</style>
