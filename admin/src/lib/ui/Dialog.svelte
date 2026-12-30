<script lang="ts">
  import type { Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";

  let {
    title,
    wide = false,
    focusTitle = false,
    describedby,
    ondismiss,
    onescape,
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
    /** Set, Escape alone calls it, with no [×]: for a dialog whose own button is the safe way out. */
    onescape?: () => void;
    children: Snippet;
  } = $props();
  const dismiss = $derived(ondismiss ?? onescape);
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
    if (!dismiss) reopen();
    else if (mounted) dismiss();
  }
</script>

<dialog
  bind:this={el}
  class="modal"
  class:wide
  aria-labelledby="{id}-title"
  aria-describedby={describedby}
  closedby={dismiss ? "closerequest" : "none"}
  oncancel={(e) => {
    e.preventDefault();
    dismiss?.();
  }}
  onclose={closed}
>
  {#if ondismiss}<button type="button" class="x" aria-label={t("schedule.close")} onclick={ondismiss}>×</button>{/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (it's only ever -1: focusable by script, not by Tab) -->
  <h2 id="{id}-title" tabindex={focusTitle ? -1 : undefined} bind:this={heading}>{title}</h2>
  {@render children()}
</dialog>
