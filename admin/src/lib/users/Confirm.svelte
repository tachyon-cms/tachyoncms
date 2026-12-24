<script lang="ts">
  // The confirm every step 3 dialog uses (C15): a question, what follows from it, Cancel and the
  // action. Its heading takes the first focus and the opener gets it back on close (D22); a
  // caller that removed the opener moves focus itself.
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
    onconfirm,
    oncancel,
  }: {
    title: string;
    children: Snippet;
    action: string;
    busy: boolean;
    problem?: Problem;
    /** The action ends or deletes something: a red button. */
    danger?: boolean;
    onconfirm: () => void;
    oncancel: () => void;
  } = $props();
  const opener = document.activeElement as HTMLElement | null;
  let box: HTMLElement;

  // After Dialog's own effect, which opened it.
  $effect(() => {
    const heading = box.closest("dialog")?.querySelector("h2");
    heading?.setAttribute("tabindex", "-1");
    heading?.focus();
    return () => {
      if (opener?.isConnected) opener.focus();
    };
  });
</script>

<Dialog {title}>
  <div bind:this={box}>
    {@render children()}
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
    <div class="buttons">
      <button type="button" disabled={busy} onclick={oncancel}>{t("confirm.cancel")}</button>
      <button type="button" class={danger ? "danger" : "primary"} disabled={busy} onclick={onconfirm}>{action}</button>
    </div>
  </div>
</Dialog>
