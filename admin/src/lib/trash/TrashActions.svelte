<script lang="ts">
  // A trashed row's actions (D8), WordPress's words, each naming its row for a screen reader.
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";

  let { title, busy, onrestore, onpurge }: { title: string; busy: boolean; onrestore: (opener: HTMLElement) => void; onpurge: () => void } = $props();
</script>

<button type="button" class="restore" disabled={busy} onclick={(e) => onrestore(e.currentTarget)}>{t("trash.restore")} <span class="vh">{title}</span></button>
<span aria-hidden="true">|</span>
<!-- Focused first: Safari doesn't focus a clicked button, and the confirm hands focus back to it. -->
<button
  type="button"
  disabled={busy}
  onclick={(e) => {
    e.currentTarget.focus();
    onpurge();
  }}>{t("trash.purge")} <span class="vh">{title}</span></button
>

<style>
  button {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-danger);
    text-decoration: underline;
    /* The title cell breaks anywhere; an action's words stay whole. */
    white-space: nowrap;
  }
  .restore {
    color: var(--c-accent);
  }
</style>
