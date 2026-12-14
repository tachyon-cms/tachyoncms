<script lang="ts" module>
  import "#lib/builder/text.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { indexable } from "../checks.ts";

  /** The switch that changes what `f` stores (D8d), if its kind has one. */
  export const shapeKey = (f: Field) =>
    f.type === "text" || f.type === "number" ? "hasMany" : f.type === "select" ? "multiple" : f.type === "date" ? "dateOnly" : undefined;
  /** Whether unique and filterable are offered: at the top, on a kind with one comparable value. */
  export const offersIndex = (f: Field, top: boolean) => top && typeof f.virtual !== "string" && indexable(f);
  /** Whether the Rules section has anything for `f`. */
  export const hasRules = (f: Field, top: boolean) =>
    typeof f.virtual !== "string" && (["text", "textarea", "number", "relationship", "upload", "join", "array", "blocks", "collapsible"].includes(f.type) || !!shapeKey(f) || offersIndex(f, top));
</script>

<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "./Check.svelte";
  import Num from "./Num.svelte";

  // Rules (D8): the kind's limits, the switch that changes what it stores (editable only while
  // the field is new, D8d, R20), and unique and filterable where the server indexes them.
  let { draft, field, top, stored }: { draft: Draft; field: Field; top: boolean; stored: Field | undefined } = $props();
  const key = $derived(shapeKey(field));
  const on = $derived(key ? field[key] === true : false);
  // What's stored for it, when that's this kind: another kind's values never fit either shape.
  const saved = $derived(stored?.type === field.type ? stored : undefined);
  // Free while nothing's stored for it, or while it differs from what is, so a flip made
  // elsewhere can be undone (D8d, R20). Once shown it stays while the panel is open, so a flip
  // back doesn't take the focused checkbox away.
  let shown = $state(false);
  const free = $derived(shown || !saved || !key || on !== (saved[key] === true));
  $effect(() => {
    if (free) shown = true;
  });
  const lengths = $derived(field.type === "text" || field.type === "textarea");
  const list = $derived((field.type === "text" || field.type === "number") && field.hasMany === true);

  // What the switch says, ticked or not; a saved field shows the words for where it stands.
  const words = $derived.by(() => {
    switch (field.type) {
      case "text":
        return { label: t("builder.settings.listOfValues"), on: t("builder.settings.listOfValues"), off: t("builder.settings.oneValue") };
      case "number":
        return { label: t("builder.settings.list"), on: t("builder.settings.list"), off: t("builder.settings.oneValue") };
      case "select":
        return { label: t("builder.settings.multiple"), on: t("builder.settings.manyPicked"), off: t("builder.settings.onePicked") };
      default:
        return { label: t("builder.settings.dateOnly"), on: t("builder.settings.dateOnly"), off: t("builder.settings.dateTime") };
    }
  });

  const KEPT = ["default", "minRows", "maxRows", "unique", "filterable"];
  /** Turns the shape switch on or off, dropping what the other shape can't hold: the default,
   * Min and Max items off a list, and unique and filterable on one. Back at the stored shape,
   * those come back as stored. */
  function reshape(value: boolean) {
    if (!key) return;
    draft.set(field, key, value, false);
    if (saved && value === (saved[key] === true)) {
      for (const k of KEPT) draft.set(field, k, saved[k] === undefined ? undefined : structuredClone(saved[k]));
      return;
    }
    draft.set(field, "default", undefined);
    if (!value) for (const k of ["minRows", "maxRows"]) draft.set(field, k, undefined);
    else if (key !== "dateOnly") for (const k of ["unique", "filterable"]) draft.set(field, k, undefined);
  }
</script>

{#if lengths}
  <div class="pair">
    <Num label={t("builder.settings.minLength")} whole value={field.minLength} onwrite={(n) => draft.set(field, "minLength", n)} />
    <Num label={t("builder.settings.maxLength")} whole value={field.maxLength} onwrite={(n) => draft.set(field, "maxLength", n)} />
  </div>
{/if}
{#if field.type === "number"}
  <div class="pair">
    <Num label={t("builder.settings.minimum")} value={field.min} onwrite={(n) => draft.set(field, "min", n)} />
    <Num label={t("builder.settings.maximum")} value={field.max} onwrite={(n) => draft.set(field, "max", n)} />
  </div>
  <Check label={t("builder.settings.integer")} checked={field.integer === true} onchange={(v) => draft.set(field, "integer", v, false)} />
{/if}
{#if key}
  {#if free}
    <Check label={words.label} checked={on} onchange={reshape} />
  {:else}
    <div class="fixed">
      <p>{on ? words.on : words.off}</p>
      <p class="hint">{t("builder.settings.shapeFixed")}</p>
    </div>
  {/if}
{/if}
{#if list}
  <div class="pair">
    <Num label={t("builder.settings.minItems")} whole value={field.minRows} onwrite={(n) => draft.set(field, "minRows", n)} />
    <Num label={t("builder.settings.maxItems")} whole value={field.maxRows} onwrite={(n) => draft.set(field, "maxRows", n)} />
  </div>
{/if}
{#if field.type === "array" || field.type === "blocks"}
  {@const rows = field.type === "array"}
  <div class="pair">
    <Num label={rows ? t("builder.settings.minRows") : t("builder.settings.minBlocks")} whole value={field.minRows} onwrite={(n) => draft.set(field, "minRows", n)} />
    <Num label={rows ? t("builder.settings.maxRows") : t("builder.settings.maxBlocks")} whole value={field.maxRows} onwrite={(n) => draft.set(field, "maxRows", n)} />
  </div>
{/if}
{#if field.type === "collapsible"}
  <Check label={t("builder.settings.startClosed")} checked={field.initiallyCollapsed === true} onchange={(v) => draft.set(field, "initiallyCollapsed", v, false)} />
{/if}
{#if offersIndex(field, top)}
  <Check label={t("builder.settings.unique")} checked={field.unique === true} onchange={(v) => draft.set(field, "unique", v, false)} />
  <Check label={t("builder.settings.filterable")} checked={field.filterable === true} onchange={(v) => draft.set(field, "filterable", v, false)} />
{/if}

<style>
  .pair {
    display: flex;
    flex-wrap: wrap;
    align-items: start;
    gap: 0.75rem 1.5rem;
  }
  .fixed p {
    margin: 0;
  }
  .hint {
    margin: 0;
    max-width: 40rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
</style>
