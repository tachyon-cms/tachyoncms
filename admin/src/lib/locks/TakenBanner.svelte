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
    /** Taken over; found someone on a re-take after a lapse; or you, in another tab. */
    mode: "taken" | "retake" | "self";
    onretake: () => void;
    /** The unsaved changes as text, a "{label}: {value}" line per field. */
    changes: () => string;
  } = $props();
  const name = $derived(by.name?.trim() || t("locks.someone"));
  const text = $derived(mode === "self" ? t("locks.tookOverSelf") : mode === "retake" ? t("locks.editingNow", { name, time: since }) : t("locks.tookOver", { name, time: since }));
  // Dropped once the person acts on it or moves into it.
  let alerting = $state(true);
  let asking = $state(false);
  let opener = $state<HTMLElement>();
  let said = $state("");

  async function copy() {
    alerting = false;
    said = "";
    // A failed copy says nothing: "Copied" not said is the sign, and the text is still on screen.
    await navigator.clipboard.writeText(changes()).then(async () => {
      await tick();
      said = t("media.copied");
    }, () => {});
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
        said = "";
        asking = true;
      }}>{t("locks.takeBack")}</button
    >
  </div>
  <p class="live" role="status">{asking ? "" : said}</p>
</div>
{#if asking}
  <Confirm
    title={t("locks.takeBackAsk", { name })}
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
    <p class="live" role="status">{said}</p>
  </Confirm>
{/if}

<style>
  .taken-buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 0.75rem;
  }
</style>
