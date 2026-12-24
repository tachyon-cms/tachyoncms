<script lang="ts">
  import type { Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";

  let {
    title,
    wide = false,
    focusTitle = false,
    describedby,
    ondismiss,
    children,
  }: {
    title: string;
    wide?: boolean;
    /** The title takes the first focus, as a confirmation's does (D22); else the browser's first control. */
    focusTitle?: boolean;
    /** The id of the text that says what the dialog is about, read with its title. */
    describedby?: string;
    /** Set, a [×] and Escape call it; unset, only a choice inside ends the dialog. */
    ondismiss?: () => void;
    children: Snippet;
  } = $props();
  const id = $props.id();
  let el: HTMLDialogElement;
  let heading: HTMLElement;
  let mounted = false;

  // A modal <dialog> makes the page behind it inert and keeps focus inside, and the page's
  // state stays as it was underneath. It's shown while mounted.
  $effect(() => {
    mounted = true;
    el.showModal();
    if (focusTitle) heading.focus();
    return () => {
      mounted = false;
      el.close();
    };
  });

  // A browser may close a modal on Escape even when `cancel` is refused (it can't be
  // refused twice without a fresh click or key), so it opens again: only a choice ends it.
  function reopen() {
    if (mounted && el.isConnected) el.showModal();
  }
  // A browser that closed it anyway (a second Escape can't be refused) counts as a dismissal.
  function closed() {
    if (!ondismiss) reopen();
    else if (mounted) ondismiss();
  }
</script>

<dialog
  bind:this={el}
  class:wide
  aria-labelledby="{id}-title"
  aria-describedby={describedby}
  closedby={ondismiss ? "closerequest" : "none"}
  oncancel={(e) => {
    e.preventDefault();
    ondismiss?.();
  }}
  onclose={closed}
>
  {#if ondismiss}<button type="button" class="x" aria-label={t("schedule.close")} onclick={ondismiss}>×</button>{/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (it's only ever -1: focusable by script, not by Tab) -->
  <h2 id="{id}-title" tabindex={focusTitle ? -1 : undefined} bind:this={heading}>{title}</h2>
  {@render children()}
</dialog>

<style>
  dialog {
    width: min(26rem, calc(100vw - 2rem));
    box-sizing: border-box;
    border: 1px solid var(--c-border);
    border-radius: 8px;
    padding: 1.5rem;
    background: var(--c-surface);
    color: var(--c-text);
  }
  dialog.wide {
    width: min(48rem, calc(100vw - 2rem));
  }
  dialog::backdrop {
    background: rgb(17 19 21 / 0.6);
  }
  .x {
    float: right;
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1.25rem;
    /* A title naming a one-word, very long label breaks rather than scrolling the dialog. */
    overflow-wrap: anywhere;
  }
  /* Its buttons too, as a review's names a field. Only here: in a tight toolbar it would let a
     short label like "Search" break mid-word. */
  dialog :global(button) {
    overflow-wrap: anywhere;
  }
  /* A dialog's row of choices, and an action that ends or deletes something. Here once, not in
     each dialog's own CSS. */
  dialog :global(.buttons) {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
  /* Fills any .danger inside a Dialog red, not only a button's text. */
  dialog :global(.danger) {
    border-color: var(--c-danger);
    background: var(--c-danger);
    color: #fff; /* 6.6:1 on --c-danger */
    font-weight: 600;
  }
</style>
