<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import type { StaleChoice } from "./stale.ts";

  // Someone saved first (D15): what changed there, and the choice of whose version stays. The
  // typing stays in the form until a choice is made. Escape is "Keep editing": nothing is
  // saved and nothing is lost, and the next save asks again.
  let {
    label,
    theirs,
    both,
    publishing = false,
    returnTo = null,
    onchoose,
  }: {
    label: string;
    /** Labels of the fields only they changed, which stay as theirs. */
    theirs: string[];
    /** Labels of the fields both changed, which saving makes this editor's. */
    both: string[];
    /** The write was a publish, which ships their changes too. */
    publishing?: boolean;
    /** Where focus goes after: what had it when the write began, a button the write then
     * disabled. Without it, what had focus as this opened (a field an autosave left). */
    returnTo?: HTMLElement | null;
    onchoose: (choice: StaleChoice) => void;
  } = $props();
  const id = $props.id();
  let el: HTMLDialogElement;
  let keep: HTMLButtonElement;

  // A modal <dialog> keeps focus inside and makes the page inert; focus goes back where it was.
  $effect(() => {
    const back = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    el.showModal();
    // The choice that loses nothing, first.
    keep.focus();
    return () => {
      el.close();
      const to = returnTo ?? back;
      // After the write's buttons are enabled again, so it can take focus.
      setTimeout(() => {
        if (to?.isConnected) to.focus();
      });
    };
  });

  // "Slug and Summary": a sentence's list.
  const list = new Intl.ListFormat("en", { type: "conjunction" });
  const fields = $derived([...both, ...theirs]);

  function reload() {
    if (confirm(t("stale.discard"))) onchoose("reload");
  }
</script>

<dialog
  bind:this={el}
  aria-labelledby="{id}-title"
  aria-describedby="{id}-body"
  oncancel={(e) => {
    e.preventDefault();
    onchoose("keep");
  }}
>
  <h2 id="{id}-title">{t("stale.title")}</h2>
  <p id="{id}-body">{t("stale.body", { label })}</p>
  {#if fields.length}
    <p class="changed">{t("stale.changed")}</p>
    <ul>
      {#each fields as f, i (i)}<li>{f}</li>{/each}
    </ul>
    <!-- Save my changes sends only the fields changed here: theirs elsewhere stay, and a field
         both changed becomes mine. -->
    {#if both.length}<p class="note">{t("stale.bothReplaced", { fields: list.format(both) })}</p>{/if}
    {#if theirs.length}
      <p class="note">{t("stale.theirsStay", { fields: list.format(theirs) })}</p>
      {#if publishing}<p class="note">{t("stale.publishIncludes", { fields: list.format(theirs) })}</p>{/if}
    {/if}
  {/if}
  <div class="actions">
    <button type="button" class="primary" onclick={() => onchoose("mine")}>{t("stale.mine")}</button>
    <button type="button" onclick={reload}>{t("stale.reload")}</button>
    <button type="button" bind:this={keep} onclick={() => onchoose("keep")}>{t("stale.keep")}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(30rem, calc(100vw - 2rem));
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
  p {
    margin: 0 0 0.75rem;
  }
  .changed {
    margin-bottom: 0.25rem;
    font-weight: 600;
  }
  .note {
    color: var(--c-muted);
  }
  ul {
    margin: 0 0 0.75rem;
    padding-left: 1.25rem;
  }
  /* One choice per row, full width: three in a row wrap unevenly at any width the dialog has. */
  .actions {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
  }
</style>
