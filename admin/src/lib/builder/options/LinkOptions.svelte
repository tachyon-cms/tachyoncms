<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { topLevel } from "#lib/schema/title.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { indexable } from "../checks.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { holdsFiles, isCollection, targetsOf, worldWith } from "../linked.ts";
  import Check from "./Check.svelte";
  import { CALLER } from "./DefaultValue.svelte";
  import Num from "./Num.svelte";
  import WhereFilter from "./WhereFilter.svelte";

  // A relationship's or an upload's settings (D8): what it links to and which items it offers
  // (`part` "main"), or its rules: Holds several links, Min and Max, how deep it populates, and
  // an upload's preview (`part` "rules").
  let { draft, field, stored, part }: { draft: Draft; field: Field; stored: Field | undefined; part: "main" | "rules" } = $props();
  const b = builder();
  const upload = $derived(field.type === "upload");
  const world = $derived(worldWith(b.world, draft.schema));
  const offered = $derived(world.filter((e) => isCollection(e.schema) && (!upload || holdsFiles(e.schema))));
  const targets = $derived(targetsOf(field));
  const schemas = $derived(targets.map((s) => world.find((e) => e.schema.slug === s)?.schema));

  /** Writes the targets ticked: one as a string, several as a list (polymorphic), and back to
   * what's stored when that's the set again. A link of several, or of many, holds no one
   * comparable value, so unique and filterable go with the change. */
  function retarget(slug: string, on: boolean) {
    const next = on ? offered.map((e) => e.schema.slug).filter((s) => s === slug || targets.includes(s)) : targets.filter((s) => s !== slug);
    const was = stored ? targetsOf(stored) : undefined;
    const same = was && was.length === next.length && was.every((s) => next.includes(s));
    draft.set(field, "relationTo", same ? structuredClone($state.snapshot(stored!.relationTo)) : next.length === 1 ? next[0] : next);
    loseIndex();
    // The creator default is a users link's alone (D8a).
    if (field.default === CALLER && field.relationTo !== "users") draft.set(field, "default", undefined);
  }
  function loseIndex() {
    if (!indexable(field)) for (const k of ["unique", "filterable"]) draft.set(field, k, undefined);
  }
  function several(on: boolean) {
    draft.set(field, "hasMany", on, false);
    if (!on) for (const k of ["minRows", "maxRows"]) draft.set(field, k, undefined);
    else if (field.default === CALLER) draft.set(field, "default", undefined);
    loseIndex();
  }

  // The filter is over the fields every target has, as the server checks it against each,
  // through rows and other layout.
  const filterFields = $derived(
    schemas.every((s) => !!s)
      ? topLevel(schemas[0]?.fields ?? []).filter((f) => schemas.every((s) => topLevel(s!.fields).some((g) => g.name === f.name && g.type === f.type)))
      : [],
  );
  const filterTargets = $derived(schemas.every((s) => !!s) && schemas.length ? { ...schemas[0]!, fields: filterFields } : undefined);
  const PREVIEW = { "": undefined, true: true, false: false } as const;
</script>

{#if part === "main"}
  <fieldset class="plain">
    <legend>{upload ? t("builder.add.filesFrom") : t("builder.add.linksTo")}</legend>
    <div class="targets">
      {#each offered as e (e.schema.slug)}
        <Check label={labelOf(e.schema).plural} value={e.schema.slug} checked={targets.includes(e.schema.slug)} onchange={(on) => retarget(e.schema.slug, on)} />
      {/each}
    </div>
    <p class="hint">{t("builder.settings.createFirst")}</p>
  </fieldset>
  <!-- The server refuses a filter on a field its creator fills in (D8a). -->
  {#if field.default !== CALLER}
    <WhereFilter {draft} {field} key="filterOptions" label={t("builder.settings.filterOptions")} target={filterTargets} schemas={world} />
  {/if}
{:else}
  <Check label={t("builder.settings.several")} checked={field.hasMany === true} onchange={several} />
  {#if field.hasMany === true}
    <div class="pair">
      <Num label={t("builder.settings.minItems")} whole value={field.minRows} onwrite={(n) => draft.set(field, "minRows", n)} />
      <Num label={t("builder.settings.maxItems")} whole value={field.maxRows} onwrite={(n) => draft.set(field, "maxRows", n)} />
    </div>
  {/if}
  <label class="line">
    <span>{t("builder.settings.maxDepth")}</span>
    <select value={String(field.maxDepth ?? "")} onchange={(e) => draft.set(field, "maxDepth", e.currentTarget.value === "" ? undefined : Number(e.currentTarget.value))}>
      <option value="">{t("builder.settings.unset")}</option>
      {#each [0, 1, 2, 3, 4, 5] as n (n)}<option value={String(n)}>{n}</option>{/each}
    </select>
  </label>
  {#if upload}
    <label class="line">
      <span>{t("builder.settings.preview")}</span>
      <select
        value={field.displayPreview === undefined ? "" : String(field.displayPreview)}
        onchange={(e) => draft.set(field, "displayPreview", PREVIEW[e.currentTarget.value as keyof typeof PREVIEW])}
      >
        <option value="">{t("builder.settings.unset")}</option>
        <option value="true">{t("list.yes")}</option>
        <option value="false">{t("list.no")}</option>
      </select>
    </label>
  {/if}
{/if}

<style>
  /* Every settings form's unboxed fieldset. */
  :global(fieldset.plain) {
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  :global(.plain > legend) {
    padding: 0;
    margin-bottom: 0.375rem;
    font-weight: 600;
  }
  .targets {
    display: flex;
    flex-wrap: wrap;
    gap: 0.375rem 1.25rem;
  }
  .hint {
    margin: 0.375rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .pair {
    display: flex;
    flex-wrap: wrap;
    align-items: start;
    gap: 0.75rem 1.5rem;
  }
  .line {
    display: grid;
    gap: 0.25rem;
    justify-items: start;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  select {
    width: auto;
    min-width: 6rem;
  }
</style>
