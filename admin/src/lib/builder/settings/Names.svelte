<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref } from "#lib/nav.ts";
  import { fieldLabel, humanise, labelOf } from "#lib/schema/labels.ts";
  import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { slugProblem } from "../save.ts";

  type Labels = { singular?: string; plural?: string };

  // Names (D9): the labels writers see, both or neither; the slug, fixed (R9). Built-in users'
  // are read-only. A shared block also says where it's used, each place a link to its builder.
  let { draft, world, readOnly = false }: { draft: Draft; world: SchemaEntry[]; readOnly?: boolean } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  // Users' built-in names, each falling back to the slug as words, never to the other one.
  const labels = $derived(
    (readOnly ? { singular: s.labels?.singular ?? humanise(s.slug), plural: s.labels?.plural ?? humanise(s.slug) } : (s.labels ?? {})) as Labels,
  );
  // Not stored yet: the slug can still change, as when the server says it's taken (D15).
  const slugError = $derived(draft.baseline ? undefined : slugProblem(s.slug, world));
  const half = $derived(s.labels && !readOnly ? (!labels.singular ? "singular" : !labels.plural ? "plural" : undefined) : undefined);

  function relabel(key: "singular" | "plural", text: string) {
    const next = { singular: labels.singular ?? "", plural: labels.plural ?? "", [key]: text };
    draft.set(s, "labels", next.singular || next.plural ? next : undefined);
  }

  /** Each blocks or rich text field under `fields` offering `slug`, with its data path, once. */
  function places(fields: Field[], slug: string, prefix = ""): [string, Field][] {
    return fields.flatMap((f): [string, Field][] => {
      const path = f.name ? `${prefix}${f.name}` : prefix.replace(/\.$/, "");
      const at = f.name ? `${path}.` : prefix;
      const blocks = (Array.isArray(f.blocks) ? f.blocks : []) as { blockRef?: string; fields?: Field[] }[];
      return [
        ...(blocks.some((b) => b.blockRef === slug) ? [[path, f] as [string, Field]] : []),
        ...places(f.fields ?? [], slug, at),
        ...(f.tabs ?? []).flatMap((tab) => places(tab.fields ?? [], slug, tab.name ? `${prefix}${tab.name}.` : prefix)),
        ...blocks.flatMap((b) => places(b.fields ?? [], slug, at)),
      ];
    });
  }
  const usedIn = $derived(
    s.kind === "block"
      ? world
          .filter((e) => e.schema.slug !== s.slug)
          .flatMap((e) => {
            const type = labelOf(e.schema);
            const name = e.schema.kind === "global" || e.schema.kind === "block" ? type.singular : type.plural;
            return places(e.schema.fields, s.slug).map(([path, f]) => ({ key: `${e.schema.slug}:${path}`, slug: e.schema.slug, name, field: fieldLabel(f) }));
          })
          .filter((u, i, all) => all.findIndex((x) => x.key === u.key) === i)
      : [],
  );
</script>

<div class="sentence">
  <label
    >{t("builder.settings.plural")}
    <input
    id="setting-labels.plural"
    type="text"
    readonly={readOnly}
    value={labels.plural ?? ""}
    aria-invalid={half === "plural" ? "true" : undefined}
    aria-describedby={half === "plural" ? `${uid}-half` : undefined}
    oninput={(e) => relabel("plural", e.currentTarget.value)}
  /></label>
  <label
    >{t("builder.settings.singular")}
    <input
    id="setting-labels.singular"
    type="text"
    readonly={readOnly}
    value={labels.singular ?? ""}
    aria-invalid={half === "singular" ? "true" : undefined}
    aria-describedby={half === "singular" ? `${uid}-half` : undefined}
    oninput={(e) => relabel("singular", e.currentTarget.value)}
  /></label>
</div>
{#if half}<p class="field-error" id="{uid}-half">{t("builder.settings.labelsBoth")}</p>{/if}
{#if draft.baseline}
  <p class="hint">{t("builder.settings.slugFixed", { slug: s.slug })}</p>
{:else}
  <label
    >{t("builder.create.slug")}
    <input
      id="setting-slug"
      type="text"
      spellcheck="false"
      autocapitalize="off"
      value={s.slug}
      aria-invalid={slugError ? "true" : undefined}
      aria-describedby="{uid}-slug-hint{slugError ? ` ${uid}-slug` : ''}"
      oninput={(e) => draft.set(s, "slug", e.currentTarget.value)}
    /></label
  >
  {#if slugError}<p class="field-error" id="{uid}-slug">{slugError}</p>{/if}
  <p class="hint" id="{uid}-slug-hint">{t("builder.create.slugHint")}</p>
{/if}
{#if readOnly}<p class="hint">{t("types.what.builtin")}</p>{/if}
{#if usedIn.length}
  <p class="hint">
    <span>{t("builder.settings.usedIn")}</span>
    {#each usedIn as u, i (u.key)}{#if i}{t("builder.settings.listSep")}{/if}<a href={builderHref(u.slug, { tab: "fields" })}>{t("builder.settings.usedAt", { type: u.name, field: u.field })}</a>{/each}
  </p>
{/if}
