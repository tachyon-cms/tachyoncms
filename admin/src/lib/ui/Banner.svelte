<script lang="ts">
  import type { Snippet } from "svelte";

  // `text` may hold `code` spans in backticks, as the spec's messages do; they render as <code>.
  let { text, tone = "error", children }: { text: string; tone?: "error" | "info"; children?: Snippet } = $props();
  const parts = $derived(text.split("`"));
</script>

<div class="banner {tone}" role={tone === "error" ? "alert" : "status"}>
  <p>{#each parts as part, i (i)}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}</p>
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
  p {
    margin: 0;
    color: var(--c-text);
    overflow-wrap: anywhere;
  }
</style>
