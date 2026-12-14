<script lang="ts">
  import "#lib/builder/text.ts";
  import "#lib/builder/delete-text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import type { SchemaEntry } from "#lib/session.svelte.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { blockUses } from "../types-list.ts";

  // Settings › Danger zone (D16): deleting the content type, on the stored schema and version
  // (never the draft's edits). A shared block in use offers only links to where it's used; the
  // dialog, with its counts and confirm, loads only when asked for.
  let { draft, world }: { draft: Draft; world: SchemaEntry[] } = $props();
  const stored = $derived(draft.baseline!);
  const block = $derived(stored.kind === "block");
  const name = $derived(stored.kind === "collection" || !stored.kind ? labelOf(stored).plural : labelOf(stored).singular);
  const uses = $derived(block ? blockUses(world, stored.slug) : []);
  const [before, after] = $derived(t("builder.delete.blockUsed").split("{places}"));

  let DeleteDialog = $state<typeof import("../DeleteDialog.svelte").default>();
  let open = $state(false);
  let opener = $state<HTMLButtonElement>();

  async function show() {
    DeleteDialog ??= (await import("../DeleteDialog.svelte")).default;
    open = true;
  }
  async function close() {
    open = false;
    await tick();
    opener?.focus();
  }
</script>

{#if uses.length}
  <p>
    {before}{#each uses as u, i (u.key)}{#if i}{t("builder.settings.listSep")}{/if}<a href={builderHref(u.slug, { tab: "fields" })}
        >{t("builder.settings.usedAt", { type: u.name, field: u.field })}</a
      >{/each}{after}
  </p>
{:else}
  <button type="button" class="danger" bind:this={opener} onclick={show}>
    {block ? t("builder.delete.blockButton") : t("builder.delete.button", { name })}
  </button>
{/if}
{#if open && DeleteDialog}
  <DeleteDialog
    schema={stored}
    version={draft.version}
    {world}
    onclose={close}
    ondeleted={() => {
      // The type is gone: its unsaved edits have nothing left to be saved to, so leaving doesn't ask.
      draft.baseline = $state.snapshot(draft.schema);
    }}
  />
{/if}

<style>
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  a {
    display: inline-block;
    min-height: 24px;
  }
  .danger {
    /* Its own width, not the grid column's, as the tab's other buttons. */
    justify-self: start;
    border-color: var(--c-danger);
    color: var(--c-danger);
    font-weight: 600;
  }
</style>
