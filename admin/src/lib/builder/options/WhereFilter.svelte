<script lang="ts">
  import "#lib/builder/text.ts";
  import { SvelteMap } from "svelte/reactivity";
  import type { Where } from "#lib/api/where.ts";
  import type { LinkCache } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import Filter from "#lib/list/Filter.svelte";
  import { filterableFields, forServer, fromServer, fromWhere, toWhere } from "#lib/list/filters.ts";
  import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
  import type { Draft } from "../draft.svelte.ts";

  // "Only offer items that match…" and "Only items that match…" (D8): step 1's filter builder
  // over `target`'s fields, ANDed, writing `field[key]`. A stored filter it can't show (an OR
  // group, a field it doesn't offer) is kept as is, with [Remove]. Dates are written as the
  // list page sends them (`forServer`), and read back as picked.
  let { draft, field, key, label, target, schemas }: { draft: Draft; field: Field; key: string; label: string; target: Schema | undefined; schemas: SchemaEntry[] } =
    $props();
  const uid = $props.id();
  const links: LinkCache = new SvelteMap();
  const where = $derived(field[key] as Where | undefined);
  const fields = $derived(target ? filterableFields(target, () => true).filter((f) => typeof f.virtual !== "string") : []);
  const read = $derived(fromWhere(where, fields));
  const custom = $derived(!!where && (read.dropped > 0 || !read.rows.length));
</script>

{#if fields.length || where}
  <div class="where" role="group" aria-labelledby="{uid}-label">
    <p class="label" id="{uid}-label">{label}</p>
    {#if custom}
      <p class="custom">
        <span id="{uid}-custom">{t("builder.settings.customFilter")}</span>
        <button type="button" aria-describedby="{uid}-custom" onclick={() => draft.set(field, key, undefined)}>{t("builder.settings.filterRemove")}</button>
      </p>
    {:else}
      <Filter {fields} rows={fromServer(read.rows, fields)} {links} {schemas} onapply={async (rows) => draft.set(field, key, toWhere(forServer(rows, fields)))} />
    {/if}
  </div>
{/if}

<style>
  .where {
    min-width: 0;
  }
  .label {
    margin: 0 0 0.375rem;
    font-weight: 600;
  }
  .custom {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 0.75rem;
    align-items: center;
    margin: 0;
  }
  /* The filter's own bottom margin is for a list page; here the section spaces it. */
  .where :global(.filters) {
    margin: 0;
  }
</style>
