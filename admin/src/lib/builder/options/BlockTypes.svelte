<script lang="ts" module>
  // Block types added here, with the baseline they were added over: a type is new until a save
  // gives the draft another baseline, so its slug stays editable till then (R9), even where a
  // removed type stored the same slug.
  const added = new WeakMap<object, unknown>();
</script>

<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { blockLabel } from "#lib/schema/blocks.ts";
  import { builderHref } from "#lib/nav.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { blockSlug } from "../types.ts";
  import { holdsKept } from "./write.ts";

  type Obj = Record<string, unknown>;
  type Labels = { singular?: string; plural?: string };

  // A Flexible content field's block types, or a rich text field's blocks in the text (D8):
  // inline types with their labels and slug, shared ones by name with [Edit it] and
  // [Remove from here], and [+ Add block type].
  let { draft, field, stored, legend }: { draft: Draft; field: Field; stored: Field | undefined; legend: string } = $props();
  const b = builder();
  const uid = $props.id();
  const blocks = $derived((Array.isArray(field.blocks) ? field.blocks : []) as Obj[]);
  // Inline slugs a save keeps: those are fixed (R9).
  const saved = $derived(((stored?.blocks ?? []) as Obj[]).flatMap((x) => (typeof x.slug === "string" ? [x.slug] : [])));
  const isNew = (block: Obj) => added.has(block) && added.get(block) === draft.baseline;
  const fixed = (block: Obj) => !isNew(block) && saved.includes(block.slug as string);
  // Flexible content keeps one type at least; rich text may have none.
  const last = $derived(field.type === "blocks" && blocks.length === 1);
  const sharedOf = (slug: string) => b.world.find((e) => e.schema.kind === "block" && e.schema.slug === slug)?.schema;
  const nameOf = (block: Obj) =>
    typeof block.blockRef === "string"
      ? labelOf(sharedOf(block.blockRef) ?? { slug: block.blockRef }).singular
      : blockLabel({ slug: String(block.slug ?? ""), labels: (block.labels as Labels | undefined)?.singular ? (block.labels as Labels) : undefined });
  // Shared blocks this field doesn't offer yet.
  const unused = $derived(
    b.world.filter((e) => e.schema.kind === "block" && e.schema.slug !== draft.schema.slug && !blocks.some((x) => x.blockRef === e.schema.slug)),
  );
  let adding = $state(false);

  /** `slug`, or with `_2`, `_3`… when another type here has it. */
  function free(slug: string, except?: Obj) {
    const taken = blocks.filter((x) => x !== except).map((x) => String(x.slug ?? x.blockRef ?? ""));
    if (!taken.includes(slug)) return slug;
    for (let n = 2; ; n++) if (!taken.includes(`${slug}_${n}`)) return `${slug}_${n}`;
  }
  /** Focuses the first control of the type at `i`, else [+ Add block type]. */
  async function focusAt(i: number) {
    await tick();
    // With Add open, its New block type is what's left to go to.
    (document.getElementById(`${uid}-first-${i}`) ?? document.getElementById(`${uid}-add`) ?? document.getElementById(`${uid}-new`))?.focus();
  }
  async function open() {
    adding = true;
    await tick();
    document.getElementById(`${uid}-new`)?.focus();
  }
  function add(block: Obj) {
    if (Array.isArray(field.blocks)) field.blocks.push(block);
    else draft.set(field, "blocks", [block]);
    added.set((field.blocks as Obj[]).at(-1)!, draft.baseline);
    adding = false;
    void focusAt(blocks.length - 1);
  }
  function remove(i: number) {
    if (blocks.length === 1) draft.set(field, "blocks", undefined);
    else (field.blocks as Obj[]).splice(i, 1);
    void focusAt(i);
  }

  /** Writes the labels as typed, both or neither (the server takes both); the plural follows the
   * singular, and a new type's slug its label, until either is typed by hand. */
  function relabel(block: Obj, key: "singular" | "plural", text: string) {
    const was = (block.labels ?? {}) as Labels;
    const next = { singular: was.singular ?? "", plural: was.plural ?? "", [key]: text };
    if (key === "singular" && (was.plural ?? "") === (was.singular ?? "")) next.plural = text;
    if (key === "singular" && !fixed(block) && block.slug === free(blockSlug(was.singular ?? ""), block)) draft.set(block, "slug", free(blockSlug(text), block));
    draft.set(block, "labels", next.singular || next.plural ? next : undefined);
  }
</script>

<fieldset class="plain">
  <legend>{legend}</legend>
  {#each blocks as block, i (i)}
    {@const name = nameOf(block)}
    {#if typeof block.blockRef === "string"}
      {@const label = t("builder.settings.shared", { label: name })}
      <div class="type shared" role="group" aria-label={label}>
        <p>{label}</p>
        <div class="acts">
          <a id="{uid}-first-{i}" href={builderHref(block.blockRef, { tab: "fields" })}>{t("builder.settings.editIt")}</a>
          <button type="button" class="link" disabled={last} aria-describedby={last ? `${uid}-last` : undefined} onclick={() => remove(i)}
            >{t("builder.settings.removeHere")}</button
          >
        </div>
      </div>
    {:else}
      {@const labels = (block.labels ?? {}) as Labels}
      {@const half = block.labels ? (!labels.singular ? "singular" : !labels.plural ? "plural" : undefined) : undefined}
      {@const kept = holdsKept(b, (block.fields ?? []) as Field[])}
      <div class="type" role="group" aria-label={name}>
        <div class="names">
          <label class="line">
            <span>{t("builder.settings.singular")}</span>
            <input
              id="{uid}-first-{i}"
              type="text"
              value={labels.singular ?? ""}
              aria-invalid={half === "singular" ? "true" : undefined}
              aria-describedby={half === "singular" ? `${uid}-half-${i}` : undefined}
              oninput={(e) => relabel(block, "singular", e.currentTarget.value)} />
          </label>
          <label class="line">
            <span>{t("builder.settings.plural")}</span>
            <input
              type="text"
              value={labels.plural ?? ""}
              aria-invalid={half === "plural" ? "true" : undefined}
              aria-describedby={half === "plural" ? `${uid}-half-${i}` : undefined}
              oninput={(e) => relabel(block, "plural", e.currentTarget.value)} />
          </label>
          {#if fixed(block)}
            <p class="fixed">{t("builder.settings.slugFixed", { slug: String(block.slug) })}</p>
          {:else}
            <label class="line">
              <span>{t("builder.settings.slug")}</span>
              <input type="text" class="mono" value={String(block.slug ?? "")} oninput={(e) => draft.set(block, "slug", e.currentTarget.value.trim())} />
            </label>
            <!-- Only when no type still here has the slug: then the removed one's is what it takes. -->
            {#if saved.includes(block.slug as string) && !blocks.some((x) => x !== block && x.slug === block.slug)}<p class="note">{t("builder.settings.usesStoredBlock", { name: String(block.slug) })}</p>{/if}
          {/if}
        </div>
        {#if half}<p class="note bad" id="{uid}-half-{i}">{t("builder.settings.labelsBoth")}</p>{/if}
        <button
          type="button"
          class="link"
          disabled={last || kept}
          aria-describedby={kept ? `${uid}-kept-${i}` : last ? `${uid}-last` : undefined}
          onclick={() => remove(i)}
          >{t("rows.remove", { row: name })}</button
        >
        {#if kept}<p class="note" id="{uid}-kept-{i}">{t("builder.settings.holdsSaved")}</p>{/if}
      </div>
    {/if}
  {/each}
  {#if last}<p class="note" id="{uid}-last">{t("builder.settings.keepBlock")}</p>{/if}
  {#if adding}
    <div class="adding">
      <button type="button" id="{uid}-new" class="link" onclick={() => add({ slug: free("block"), fields: [] })}>{t("builder.add.newBlock")}</button>
      {#if unused.length}
        <label class="line">
          <span>{t("builder.add.sharedBlock")}</span>
          <select value="" onchange={(e) => e.currentTarget.value && add({ blockRef: e.currentTarget.value })}>
            <option value=""></option>
            {#each unused as e (e.schema.slug)}<option value={e.schema.slug}>{labelOf(e.schema).singular}</option>{/each}
          </select>
        </label>
      {/if}
    </div>
  {:else}
    <button type="button" id="{uid}-add" class="link add" onclick={open}><span aria-hidden="true">+</span> {t("builder.settings.addBlockType")}</button>
  {/if}
</fieldset>

<style>
  .plain {
    display: grid;
    gap: 0.5rem;
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  legend {
    padding: 0;
    margin-bottom: 0.375rem;
    font-weight: 600;
  }
  /* Each type reads as one item of the list: a rule on its left, as nested field lists have. */
  .type {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: end;
    padding: 0.25rem 0 0.25rem 0.75rem;
    border-left: 2px solid var(--c-line);
  }
  .shared {
    align-items: baseline;
  }
  /* An inline type's Remove sits under its names, where the eye ends up. */
  .type:not(.shared) {
    display: grid;
    justify-items: start;
  }
  .type p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .names {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: end;
    min-width: 0;
  }
  .line {
    display: grid;
    gap: 0.25rem;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  .line input {
    width: 12rem;
    max-width: 100%;
  }
  .mono {
    font-family: var(--font-mono, monospace);
  }
  /* Its own line under the names, at any width. */
  .note {
    flex-basis: 100%;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .note.bad {
    color: var(--c-danger);
  }
  .fixed {
    flex-basis: 100%;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .acts {
    display: flex;
    gap: 1rem;
    align-items: baseline;
  }
  .acts a {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
  }
  .adding {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1.5rem;
    align-items: end;
  }
  select {
    width: auto;
    min-width: 10rem;
  }
  .link {
    justify-self: start;
    min-height: 1.5rem;
    padding: 0 0.25rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .link:disabled {
    color: var(--c-muted);
    text-decoration: none;
    cursor: not-allowed;
  }
  @media (width < 600px) {
    .line input {
      width: 100%;
    }
    .names,
    .names .line {
      width: 100%;
    }
  }
</style>
