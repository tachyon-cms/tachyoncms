<script lang="ts">
  import type { Snippet } from "svelte";

  // `text` may hold `code` spans in backticks, as the spec's messages do; they render as <code>.
  import { t } from "#lib/i18n/t.ts";
  import { announce } from "#lib/ui/announce.svelte.ts";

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
    /** False for an info or warn banner whose words a live region elsewhere already reads out.
     *  Those banners read out through the layout's region (announce), so their controls sit
     *  outside it. */
    live?: boolean;
    children?: Snippet;
  } = $props();
  const parts = $derived(text.split("`"));
  // Gone from the screen, so taken back from the region too.
  $effect(() => {
    if (tone !== "error" && live) return announce(parts.join(""));
  });
</script>

<div class="banner {tone}" role={tone === "error" ? "alert" : undefined}>
  <p>{#each parts as part, i (i)}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}</p>
  {#if requestId}<p class="request">{t("errors.requestId", { id: requestId })}</p>{/if}
  {@render children?.()}
</div>
