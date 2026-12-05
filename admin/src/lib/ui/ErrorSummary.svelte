<script lang="ts">
  import type { SummaryItem } from "#lib/form/errors.ts";
  import { t } from "#lib/i18n/t.ts";

  // What a refused save has to fix, at the top of the form (D13): each item a link that opens
  // what holds its field and focuses it; one that no drawn field shows, as text.
  let { items, onreveal, element = $bindable() }: { items: SummaryItem[]; onreveal: (target: string) => void; element?: HTMLElement } =
    $props();
</script>

<!-- Focused when drawn, so it is read out; a live role as well would read it twice. -->
<div class="summary" tabindex="-1" bind:this={element}>
  <h2>{t("form.errorsHeading", { count: items.length })}</h2>
  <ul>
    {#each items as item, i (i)}
      {@const text = item.label ? `${item.label}: ${item.message}` : item.message}
      <li>
        {#if item.target}
          <a
            href="#{item.target}"
            onclick={(e) => {
              e.preventDefault();
              onreveal(item.target!);
            }}>{text}</a
          >
        {:else}{text}{/if}
      </li>
    {/each}
  </ul>
</div>

<style>
  .summary {
    margin: 0 0 1.5rem;
    padding: 0.75rem 1rem;
    border: 1px solid var(--c-danger);
    border-left-width: 4px;
    border-radius: 4px;
    background: var(--c-surface);
  }
  h2 {
    margin: 0 0 0.5rem;
    font-size: 1rem;
  }
  ul {
    margin: 0;
    padding-left: 1.25rem;
    overflow-wrap: anywhere;
  }
  /* WCAG 2.5.8: each link gets a 24px target, whatever the font's line height. */
  li + li {
    margin-top: 0.25rem;
  }
  a {
    display: inline-block;
    min-height: 24px;
    padding-block: 2px;
    color: var(--c-danger);
  }
</style>
