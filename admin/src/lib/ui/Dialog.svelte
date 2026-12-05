<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, children }: { title: string; children: Snippet } = $props();
  const id = $props.id();
  let el: HTMLDialogElement;

  // A modal <dialog> makes the page behind it inert and keeps focus inside, and the page's
  // state stays as it was underneath. It's shown while mounted.
  $effect(() => {
    el.showModal();
    return () => el.close();
  });
</script>

<!-- Escape would leave the dialog with no choice made, so it does nothing here. -->
<dialog bind:this={el} aria-labelledby="{id}-title" oncancel={(e) => e.preventDefault()}>
  <h2 id="{id}-title">{title}</h2>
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
  dialog::backdrop {
    background: rgb(17 19 21 / 0.6);
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1.25rem;
  }
</style>
