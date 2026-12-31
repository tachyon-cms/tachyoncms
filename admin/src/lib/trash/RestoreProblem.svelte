<script lang="ts" module>
  // Callers read the refusals through this module, so `refusals.ts` (and the history code it
  // brings) loads only with the dialog.
  export { refusals, type Refusal } from "./refusals.ts";
</script>

<script lang="ts">
  // Why a document can't be restored (D8): each refusal as the field it's about, which copy, and
  // the server's own words. A version restore (History) reuses it without "Open read only".
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import type { Refusal } from "./refusals.ts";

  let {
    title,
    refusals: rows,
    missingLink,
    onopen,
    onclose,
    opener,
  }: {
    /** The document's title, the dialog's heading. */
    title: string;
    refusals: Refusal[];
    /** The server's `code` was `missing-link`: a link points at a deleted document. */
    missingLink: boolean;
    /** Set, an "Open read only" button calls it (P24). */
    onopen?: () => void;
    onclose: () => void;
    /** What gets focus back on close: the "See why" clicked, which Safari doesn't focus on a click. */
    opener?: HTMLElement;
  } = $props();
  const id = $props.id();
  // Focus goes back to what opened it ("See why"), as Confirm's does (D22).
  // svelte-ignore state_referenced_locally (the opener when it opened, on purpose)
  const back = opener ?? (document.activeElement as HTMLElement | null);
  $effect(() => () => {
    if (back?.isConnected) back.focus();
  });
</script>

<!-- Escape is Close, its only safe way out. -->
<Dialog {title} focusTitle describedby={rows.length || missingLink ? `${id}-why` : undefined} onescape={onclose}>
  <div id="{id}-why">
    {#if rows.length}
      <ul class="refusals">
        {#each rows as r, i (i)}
          <li>
            <span class="field">{#if r.known}{r.label}{:else}<code>{r.label}</code>{/if}</span>
            {#if r.copy}
              <span class="tag {r.copy}">{r.copy === "draft" ? t("list.status.draft") : t("list.status.published")}</span>
            {/if}
            <span class="message">{r.message}</span>
          </li>
        {/each}
      </ul>
    {/if}
    {#if missingLink}<p class="note">{t("trash.problem.missingLink")}</p>{/if}
  </div>
  <div class="buttons">
    {#if onopen}<button type="button" class="primary" onclick={onopen}>{t("trash.problem.open")}</button>{/if}
    <button type="button" onclick={onclose}>{t("schedule.close")}</button>
  </div>
</Dialog>

<style>
  .refusals {
    margin: 0;
    padding: 0;
    list-style: none;
    border-top: 1px solid var(--c-line);
  }
  /* Field, tag and message on one line where they fit; the message wraps under on a phone. */
  li {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.5rem;
    align-items: baseline;
    padding: 0.625rem 0;
    border-bottom: 1px solid var(--c-line);
  }
  .field {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  code {
    font-weight: 400;
    font-size: 0.875em;
  }
  /* Which copy it's about, as a small mark rather than words in the sentence [R2]. */
  .tag {
    padding: 0 0.375rem;
    border: 1px solid currentColor;
    border-radius: 4px;
    font-size: 0.8125rem;
    line-height: 1.25rem;
  }
  .tag.draft {
    color: var(--c-warn);
  }
  .tag.published {
    color: var(--c-ok);
  }
  .message {
    flex: 1 1 12rem;
    overflow-wrap: anywhere;
  }
  .note {
    margin: 0.75rem 0 0;
    padding: 0.5rem 0.75rem;
    border-left: 4px solid var(--c-warn);
    background: var(--c-bg);
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
