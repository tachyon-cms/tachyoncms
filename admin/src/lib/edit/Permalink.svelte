<script lang="ts">
  // The permalink line under the title (D15, R29): the path only, not a link, since the
  // site's own address is server config the admin doesn't read.
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { fillUrl, waitingOn } from "./permalink.ts";

  let {
    fields,
    url,
    values,
    mode,
    onedit,
  }: {
    /** The schema's fields and its data-only ones, as the server's `data()` holds them. */
    fields: Field[];
    url: string;
    values: Record<string, unknown>;
    mode: "create" | "edit";
    /** Moves to the slug field; left out when there's none to change. */
    onedit?: () => void;
  } = $props();
  const path = $derived(fillUrl(fields, url, values));
  const waiting = $derived.by(() => {
    // The server fills a slug made from another field on create, so a new one just waits.
    if (path || mode === "create") return t("permalink.pending");
    const f = waitingOn(fields, url, values);
    return f ? t("permalink.missing", { field: fieldLabel(f) }) : t("permalink.none");
  });
</script>

<p class="permalink">
  {t("permalink.label")}
  {#if path}<span class="path">{path}</span>{:else}{waiting}{/if}
  {#if onedit}
    <button type="button" aria-label={t("permalink.editLabel")} onclick={onedit}>{t("permalink.edit")}</button>
  {/if}
</p>

<style>
  .permalink {
    /* Clear of the next field's label, so the line reads as the title's, not the slug's. */
    margin: 0.5rem 0 1.25rem;
    color: var(--c-muted);
    font-size: 0.875rem;
    overflow-wrap: anywhere;
  }
  .path {
    color: var(--c-text);
    font-family: var(--font-mono);
  }
  button {
    min-height: 1.5rem;
    margin-left: 0.25rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
</style>
