<script lang="ts">
  // The confirm every step 3 dialog uses (C15): a question, what follows from it, Cancel and the
  // action. Its heading takes the first focus, or with `safeFirst` the safe button does, and the
  // opener gets it back on close (D22); a caller that removed the opener moves focus itself.
  import type { Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import type { Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Dialog from "#lib/ui/Dialog.svelte";

  let {
    title,
    children,
    action,
    busy,
    problem,
    danger = false,
    safe,
    safeFirst = false,
    described = true,
    opener,
    onconfirm,
    oncancel,
  }: {
    title: string;
    /** What follows from it; a title that says it all needs none. */
    children?: Snippet;
    action: string;
    busy: boolean;
    problem?: Problem;
    /** The action ends or deletes something: a red button. */
    danger?: boolean;
    /** The safe button's words, when "Cancel" would read as the action (cancelling a job). */
    safe?: string;
    /** The safe button takes the first focus, not the title. */
    safeFirst?: boolean;
    /** False when the body holds controls rather than words, so it isn't read as the description. */
    described?: boolean;
    /** What gets focus back on close. A click doesn't focus a button in Safari, so the caller
     * passes the one clicked; else whatever had focus when the dialog opened. */
    opener?: HTMLElement;
    onconfirm: () => void;
    oncancel: () => void;
  } = $props();
  const id = $props.id();
  // svelte-ignore state_referenced_locally (the opener when it opened, on purpose)
  const back = opener ?? (document.activeElement as HTMLElement | null);
  let keep = $state<HTMLButtonElement>();
  // After Dialog's own effect, which opens it.
  $effect(() => {
    if (safeFirst) keep?.focus();
  });
  $effect(() => () => {
    if (back?.isConnected) back.focus();
  });
</script>

<!-- Escape is Cancel, except while the action runs, when Cancel is disabled too. -->
<Dialog {title} focusTitle={!safeFirst} describedby={children && described ? `${id}-body` : undefined} onescape={busy ? undefined : oncancel}>
  {#if children}<div id="{id}-body">{@render children()}</div>{/if}
  {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
  <div class="buttons">
    <button type="button" disabled={busy} onclick={oncancel} bind:this={keep}>{safe ?? t("session.cancel")}</button>
    <button type="button" class={danger ? "danger" : "primary"} disabled={busy} onclick={onconfirm}>{action}</button>
  </div>
</Dialog>
