<script lang="ts">
  // The publish box for a collection without drafts (D15): Create or Save, Move to Trash, and
  // when it was last saved. It sits in the form, so its button submits it.
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";

  let {
    mode,
    label,
    global = false,
    readOnly = false,
    saving,
    disabled,
    status,
    updatedAt,
    problem,
    mayTrash,
    ontrash,
  }: {
    mode: "create" | "edit";
    /** The singular label as it reads mid-sentence; a global's as written. */
    label: string;
    global?: boolean;
    readOnly?: boolean;
    saving: boolean;
    disabled: boolean;
    /** What the last save said, announced. */
    status: string;
    updatedAt?: string | null;
    problem?: Problem;
    mayTrash: boolean;
    ontrash: () => void;
  } = $props();

  // Ticks so "5m ago" keeps up while the screen stays open.
  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });
  // A server clock a little ahead of this one would read "in 2s".
  const saved = $derived(updatedAt ? ago(updatedAt, Math.max(now, Date.parse(updatedAt))) : "");
</script>

{#if readOnly}
  <p class="box publish">{global ? t("publish.readOnlyGlobal", { label }) : t("publish.readOnly", { label })}</p>
{:else}
  <!-- A group, not a labelled section: axe on a region landmark here crashed Firefox. -->
  <div class="box publish" role="group" aria-labelledby="publish-heading">
    <h2 id="publish-heading">{t("publish.heading")}</h2>
    <button class="primary" type="submit" {disabled}>
      {saving ? t("edit.saving") : mode === "create" ? t("publish.create") : t("edit.save")}
    </button>
    <LiveRegion text={status} />
    {#if saved}<p class="meta">{t("publish.lastSaved", { time: saved })}</p>{/if}
    <!-- Under the button, so a message appearing can't move it from under the pointer. -->
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
    {#if mayTrash && mode === "edit"}
      <button class="trash" type="button" disabled={saving} onclick={ontrash}>{t("publish.trash")}</button>
    {/if}
  </div>
{/if}

<style>
  .box {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1rem;
  }
  .meta {
    margin: 0.5rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .publish :global(.banner) {
    margin: 0.75rem 0 0;
  }
  /* A destructive action reads as a red link, as WordPress's does (D21). */
  .trash {
    display: block;
    margin-top: 0.75rem;
    padding: 0;
    min-height: 1.5rem;
    border: 0;
    background: none;
    color: var(--c-danger);
    text-decoration: underline;
  }
</style>
