<script lang="ts">
  // The foot of the right column (D15): the document's ID with Copy, and its API URL.
  import { t } from "#lib/i18n/t.ts";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";

  let { id, apiUrl }: { id: string; apiUrl: string | null } = $props();
  let said = $state("");

  async function copy() {
    said = "";
    try {
      await navigator.clipboard.writeText(id);
      said = t("footer.copied");
    } catch {
      // Refused by the browser (no permission, not focused); the ID is there to select.
      said = t("footer.copyFailed");
    }
  }
</script>

<div class="footer">
  {#if id}<p class="id">{t("footer.id")} <span class="mono">{id}</span></p>{/if}
  <div class="actions">
    {#if id}<button type="button" aria-label={t("footer.copyLabel")} onclick={copy}>{t("footer.copy")}</button>{/if}
    {#if apiUrl}
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the API, not an admin route -->
      <a href={apiUrl} target="_blank" rel="noopener noreferrer">{t("footer.api")}</a>
    {/if}
  </div>
  {#if id}<LiveRegion text={said} />{/if}
</div>

<style>
  .footer {
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  .id {
    margin: 0 0 0.25rem;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: 0.8125rem;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    gap: 0.75rem;
    align-items: center;
  }
  button {
    min-height: 1.5rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
  /* Neutral, as a refusal reads here too. */
  .footer :global([role="status"]) {
    margin-top: 0.25rem;
    color: var(--c-text);
  }
  /* Under the form on a narrow screen: a rule ties it to what it describes. */
  @media (width < 960px) {
    .footer {
      padding-top: 0.75rem;
      border-top: 1px solid var(--c-border);
    }
  }
</style>
