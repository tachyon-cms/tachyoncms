<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { filterableFields } from "#lib/list/filters.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { indexable } from "../checks.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { joinSources, worldWith } from "../linked.ts";
  import Num from "./Num.svelte";
  import WhereFilter from "./WhereFilter.svelte";

  // An "Items that link here" field's settings (D8): the content type and its link field that
  // points here, and which items it lists (`part` "main"); or Items per page and Sort by
  // (`part` "rules").
  let { draft, field, part }: { draft: Draft; field: Field; part: "main" | "rules" } = $props();
  const b = builder();
  const uid = $props.id();
  const world = $derived(worldWith(b.world, draft.schema));
  const sources = $derived(joinSources(world, draft.schema.slug));
  const collection = $derived(String(field.collection ?? ""));
  const source = $derived(sources.find(([e]) => e.schema.slug === collection));
  const target = $derived(world.find((e) => e.schema.slug === collection)?.schema);
  // A stored target that no longer links here stays picked, as it's stored, until changed.
  const ons = $derived(source?.[1].map(([p, f]) => [p, fieldLabel(f)]) ?? []);

  /** Another content type takes its first link field here; a sort and a filter naming the old
   * one's fields go. */
  function retarget(slug: string) {
    draft.set(field, "collection", slug);
    draft.set(field, "on", sources.find(([e]) => e.schema.slug === slug)?.[1][0]?.[0]);
    draft.set(field, "where", undefined);
    draft.set(field, "defaultSort", undefined);
  }

  // Sorted by a field there holding one comparable value, as the server's `parse_sort` takes.
  const sortable = $derived(target ? filterableFields(target, () => true).filter((f) => typeof f.virtual !== "string" && indexable(f)) : []);
  const sort = $derived(String(field.defaultSort ?? ""));
  const by = $derived(sort.replace(/^-/, ""));
  const desc = $derived(sort.startsWith("-"));
  const writeSort = (name: string, down: boolean) => draft.set(field, "defaultSort", name ? `${down ? "-" : ""}${name}` : undefined);
</script>

{#if part === "main"}
  <label class="line">
    <span>{t("builder.add.joinFrom")}</span>
    <select value={collection} onchange={(e) => retarget(e.currentTarget.value)}>
      {#if !source}<option value={collection}>{target ? labelOf(target).plural : collection}</option>{/if}
      {#each sources as [e] (e.schema.slug)}<option value={e.schema.slug}>{labelOf(e.schema).plural}</option>{/each}
    </select>
  </label>
  <label class="line">
    <span>{t("builder.add.joinOn")}</span>
    <select value={String(field.on ?? "")} onchange={(e) => draft.set(field, "on", e.currentTarget.value)}>
      {#if !ons.some(([p]) => p === field.on)}<option value={String(field.on ?? "")}>{String(field.on ?? "")}</option>{/if}
      {#each ons as [p, l] (p)}<option value={p}>{l}</option>{/each}
    </select>
  </label>
  <WhereFilter {draft} {field} key="where" label={t("builder.settings.joinWhere")} {target} schemas={world} />
{:else}
  <Num label={t("builder.settings.perPage")} whole value={field.defaultLimit} onwrite={(n) => draft.set(field, "defaultLimit", n)} />
  <fieldset class="sort">
    <legend id="{uid}-sort">{t("builder.settings.sortBy")}</legend>
    <select aria-labelledby="{uid}-sort" value={by} onchange={(e) => writeSort(e.currentTarget.value, desc)}>
      <option value="">{t("builder.settings.unset")}</option>
      {#if by && !sortable.some((f) => f.name === by)}<option value={by}>{by}</option>{/if}
      {#each sortable as f (f.name)}<option value={f.name}>{fieldLabel(f)}</option>{/each}
    </select>
    {#if by}
      {#each [[false, t("builder.settings.ascending")], [true, t("builder.settings.descending")]] as const as [down, text] (text)}
        <label class="check"><input type="radio" name="{uid}-order" checked={desc === down} onchange={() => writeSort(by, down)} /> {text}</label>
      {/each}
    {/if}
  </fieldset>
{/if}

<style>
  .line {
    display: grid;
    gap: 0.25rem;
    justify-items: start;
    max-width: 32rem;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  select {
    width: auto;
    min-width: 8rem;
    max-width: 100%;
  }
  .sort {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1.25rem;
    align-items: center;
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  legend {
    float: left;
    width: 100%;
    padding: 0;
    margin-bottom: 0.25rem;
    font-weight: 600;
  }
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    min-height: 1.5rem;
    margin: 0;
    font-weight: 400;
  }
  .check input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
  }
</style>
