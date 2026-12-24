<script lang="ts">
  import type { Snippet } from "svelte";

  // `text` may hold `code` spans in backticks, as the spec's messages do; they render as <code>.
  import { t } from "#lib/i18n/t.ts";

  let {
    text,
    requestId,
    tone = "error",
    live = true,
    children,
  }: {
    text: string;
    requestId?: string;
    tone?: "error" | "info";
    /** False for an info banner whose words a live region elsewhere already reads out. */
    live?: boolean;
    children?: Snippet;
  } = $props();
  const parts = $derived(text.split("`"));
</script>

<div class="banner {tone}" role={tone === "error" ? "alert" : live ? "status" : undefined}>
  <p>{#each parts as part, i (i)}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}</p>
  {#if requestId}<p class="request">{t("errors.requestId", { id: requestId })}</p>{/if}
  {@render children?.()}
</div>

<style>
  .banner {
    border: 1px solid currentColor;
    border-left-width: 4px;
    border-radius: 4px;
    padding: 0.75rem 1rem;
    margin: 0 0 1rem;
    background: var(--c-surface);
  }
  .error {
    color: var(--c-danger);
  }
  .info {
    color: var(--c-accent);
  }
  .request {
    margin-top: 0.25rem;
    font-size: 0.8125rem;
    color: var(--c-muted);
  }
  p {
    margin: 0;
    color: var(--c-text);
    overflow-wrap: anywhere;
  }
</style>
