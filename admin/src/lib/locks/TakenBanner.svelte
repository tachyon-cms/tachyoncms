<script lang="ts">
  // Someone took the lock from this tab (D9): the form is read only, and what was typed since
  // the last save stays on screen to copy until Take back is confirmed [B5]. An alert when it
  // first shows, then a plain banner, so it isn't read out again (D12). The caller loads
  // locks.json first.
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import Confirm from "#lib/users/Confirm.svelte";
  import type { Holder } from "./lock.ts";

  let {
    by,
    since,
    mode,
    onretake,
    changes,
  }: {
    by: Holder;
    /** The last save's time, or when it was opened, as the screen shows times. */
    since: string;
    /** Taken over; found someone on a re-take after a lapse; you took over in another tab; or a
     * re-take found you editing in another tab. */
    mode: "taken" | "retake" | "self" | "otherTab";
    onretake: () => void;
    /** The unsaved changes as text, a "{label}: {value}" line per field. */
    changes: () => string;
  } = $props();
  const name = $derived(by.name?.trim() || t("locks.someone"));
  const self = $derived(mode === "self" || mode === "otherTab");
  const text = $derived(mode === "self" ? t("locks.tookOverSelf") : mode === "otherTab" ? t("locks.otherTab") : mode === "retake" ? t("locks.editingNow", { name, time: since }) : t("locks.tookOver", { name, time: since }));
  // Dropped once the person acts on it or moves into it.
  let alerting = $state(true);
  let asking = $state(false);
  let opener = $state<HTMLElement>();
  let said = $state("");
  // A copy that failed (P33): the text, shown to select and copy by hand, so nothing is lost unseen.
  let failed = $state("");
  const id = $props.id();

  async function copy() {
    alerting = false;
    said = failed = "";
    const text = changes();
    const ok = await navigator.clipboard.writeText(text).then(
      () => true,
      () => false,
    );
    await tick();
    if (ok) said = t("media.copied");
    else failed = text;
  }
  /** The failed copy's text takes focus, selected. */
  function grab(el: HTMLTextAreaElement) {
    el.focus();
    el.select();
  }
</script>

<div class="banner info" role={alerting ? "alert" : undefined} onfocusin={() => (alerting = false)}>
  <p>{text}</p>
  <div class="taken-buttons">
    <button type="button" onclick={copy}>{t("locks.copyChanges")}</button>
    <button
      type="button"
      onclick={(e) => {
        opener = e.currentTarget;
        alerting = false;
        said = failed = "";
        asking = true;
      }}>{t("locks.takeBack")}</button
    >
  </div>
  {@render result(!asking)}
</div>
{#snippet result(here: boolean)}
  <!-- "Copied", read out. A failure is said once, as the label of the field that takes focus. -->
  <p class="live" role="status">{here ? said : ""}</p>
  {#if here && failed}
    <p id="{id}-failed">{t("locks.copyFailed")}</p>
    <textarea class="taken-copy" readonly rows="4" aria-labelledby="{id}-failed" value={failed} {@attach grab}></textarea>
  {/if}
{/snippet}
{#if asking}
  <Confirm
    described={false}
    title={self ? t("locks.takeBackAskSelf") : t("locks.takeBackAsk", { name })}
    action={t("locks.takeBack")}
    busy={false}
    {opener}
    oncancel={() => (asking = false)}
    onconfirm={() => {
      asking = false;
      onretake();
    }}
  >
    <button type="button" onclick={copy}>{t("locks.copyChanges")}</button>
    {@render result(true)}
  </Confirm>
{/if}

<style>
  .taken-buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 0.75rem;
  }
  .taken-copy {
    box-sizing: border-box;
    width: 100%;
    margin-top: 0.5rem;
  }
</style>
