<script lang="ts">
  // A new key's secret, shown once (D17). The caller holds it only while this is open and
  // empties it in `onclose`; it's never written anywhere else. The dialog won't close on Escape
  // or [×] until you've copied it or said you have.
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";

  let { secret, onclose }: { secret: string; onclose: () => void } = $props();
  const id = $props.id();
  let input = $state<HTMLInputElement>();
  let copied = $state(false);
  let refused = $state(false);
  // On open, without counting on `autofocus` straight after another dialog has closed.
  $effect(() => {
    input?.focus();
  });
  // Safari drops a selection made in `focus` (and a click's mouseup clears it), so it's made
  // again a frame later, and the mouseup that focused the field is kept from clearing it.
  let fresh = false;
  function selectAll(el: HTMLInputElement) {
    fresh = true;
    el.select();
    requestAnimationFrame(() => el.setSelectionRange(0, el.value.length));
  }
  // Inside the dialog, as the page's own live region is inert behind it.
  let said = $state("");

  async function copy() {
    said = "";
    refused = false;
    try {
      await navigator.clipboard.writeText(secret);
      copied = true;
      await tick();
      said = t("account.keys.secret.copied");
    } catch {
      // No permission, or the page wasn't focused. Focus goes back to the key, selected for
      // copying by hand, and the field reads out why with its name.
      refused = true;
      await tick();
      input?.focus();
    }
  }
</script>

<Dialog title={t("account.keys.secret.title")} describedby="{id}-warning" ondismiss={copied ? onclose : undefined}>
  <p id="{id}-warning">{t("account.keys.secret.warning")}</p>
  <!-- The first focus, as the dialog's opening gives it to `autofocus`; focused, it's all
       selected, so a screen reader reads it and Ctrl+C works (D22). -->
  <!-- svelte-ignore a11y_autofocus (a dialog opening: focus belongs inside it, on what it's for) -->
  <input
    class="key"
    type="text"
    readonly
    autofocus
    value={secret}
    bind:this={input}
    aria-label={t("account.keys.secret.label")}
    aria-describedby={refused ? `${id}-refused` : undefined}
    onfocus={(e) => selectAll(e.currentTarget)}
    onmouseup={(e) => {
      if (fresh) e.preventDefault();
      fresh = false;
    }}
  />
  {#if refused}<p id="{id}-refused" class="field-error">{t("account.keys.secret.copyFailed")}</p>{/if}
  <LiveRegion text={said} />
  <div class="buttons">
    <button type="button" onclick={copy}>{t("account.keys.secret.copy")}</button>
    <button type="button" class="primary" onclick={onclose}>{t("account.keys.secret.done")}</button>
  </div>
</Dialog>

<style>
  .key {
    font-family: var(--font-mono);
  }
</style>
