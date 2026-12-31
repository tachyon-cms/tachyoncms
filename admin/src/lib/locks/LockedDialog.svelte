<script lang="ts">
  // Someone else holds the lock (D9): who, how lately, and the three choices. Its heading takes
  // the first focus and "Go back" is the first control (P15). The caller loads locks.json first.
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import type { Holder } from "./lock.ts";

  let {
    by,
    lastActive,
    self,
    label,
    global = false,
    onback,
    onview,
    ontake,
  }: {
    by: Holder;
    lastActive: string;
    /** The holder is you, in another tab [B2]: "Edit here" moves the lock without asking. */
    self: boolean;
    /** The type's singular, as it reads in a sentence; a global's label as it is. */
    label: string;
    /** A global is named, not "this {label}" (P35). */
    global?: boolean;
    onback: () => void;
    onview: () => void;
    ontake: () => void;
  } = $props();
  const id = $props.id();
  const name = $derived(by.name?.trim() || t("locks.someone"));
</script>

<!-- Escape is View only: it leaves nothing behind and takes nothing from anyone. -->
<Dialog
  title={self ? t("locks.otherTab") : global ? t("locks.editingGlobal", { name, label }) : t("locks.editing", { name, label })}
  focusTitle
  describedby={self ? undefined : `${id}-body`}
  onescape={onview}
>
  {#if !self}<p id="{id}-body">{t("locks.lastActive", { ago: ago(lastActive) })}</p>{/if}
  <div class="buttons">
    {#if !self}<button type="button" onclick={onback}>{t("locks.back")}</button>{/if}
    {#if self}<button type="button" class="primary" onclick={ontake}>{t("locks.editHere")}</button>{/if}
    <button type="button" onclick={onview}>{t("locks.view")}</button>
    {#if !self}<button type="button" class="primary" onclick={ontake}>{t("locks.takeOver")}</button>{/if}
  </div>
</Dialog>

<style>
  p {
    margin: 0;
    color: var(--c-muted);
  }
</style>
