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
    tone?: "error" | "info" | "warn";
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
