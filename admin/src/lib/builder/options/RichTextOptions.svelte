<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { featureLabel } from "#lib/richtext/feature-labels.ts";
  import { FEATURES } from "#lib/richtext/normalise.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { holdsFiles, isCollection, worldWith } from "../linked.ts";
  import BlockTypes from "./BlockTypes.svelte";
  import Check from "./Check.svelte";

  type Obj = Record<string, unknown>;

  // A rich text field's settings (D8): its tools, what links and embeds may point at, the
  // blocks it may hold, and the files it may hold with each one's own fields.
  let { draft, field, stored }: { draft: Draft; field: Field; stored: Field | undefined } = $props();
  const b = builder();
  const uid = $props.id();
  // Grouped as the toolbar is: marks, then block styles, then what's inserted.
  const GROUPS = [
    ["bold", "italic", "underline", "strike", "code", "subscript", "superscript"],
    ["heading", "bulletList", "orderedList", "taskList", "blockquote", "codeBlock", "horizontalRule", "hardBreak"],
    ["link", "table", "relationship", "upload", "block"],
  ];
  const LINKING = ["link", "relationship", "upload"];
  const all = $derived(!Array.isArray(field.features));
  const on = $derived(all ? FEATURES : (field.features as string[]));
  const relationTo = $derived(Array.isArray(field.relationTo) ? (field.relationTo as string[]) : []);
  const blocks = $derived(Array.isArray(field.blocks) ? field.blocks : []);
  const nodes = $derived(((field.upload as Obj | undefined)?.collections ?? {}) as Obj);
  const world = $derived(worldWith(b.world, draft.schema));
  const collections = $derived(world.filter((e) => isCollection(e.schema)));
  const withFiles = $derived(collections.filter((e) => relationTo.includes(e.schema.slug) && holdsFiles(e.schema)));

  // A blocked tool is described by why, said once under the tools (D8).
  const WHY = {
    block: () => t("builder.settings.toolInUse", { setting: t("builder.settings.textBlocks") }),
    upload: () => t("builder.settings.toolInUse", { setting: t("builder.settings.textFiles") }),
    links: () => t("builder.settings.toolLinks"),
  };
  type Why = keyof typeof WHY;

  /** What turning `x` off would leave with no tool to use it, as the server checks. */
  function inUse(x: string): Why | undefined {
    if (!on.includes(x)) return undefined;
    if (x === "block" && blocks.length) return "block";
    if (x === "upload" && field.upload) return "upload";
    if (LINKING.includes(x) && relationTo.length && !on.some((y) => y !== x && LINKING.includes(y))) return "links";
    return undefined;
  }
  function tool(x: string, v: boolean) {
    draft.set(field, "features", v ? FEATURES.filter((y) => y === x || on.includes(y)) : on.filter((y) => y !== x));
  }
  /** Adds or removes `slug` only, so the stored order and targets offered nowhere stay. */
  function link(slug: string, v: boolean) {
    const next = v ? [...relationTo, slug] : relationTo.filter((s) => s !== slug);
    draft.set(field, "relationTo", next.length ? next : undefined);
  }
  function files(slug: string, v: boolean) {
    const upload = field.upload as Obj | undefined;
    if (v) {
      if (upload) draft.set(upload.collections as Obj, slug, { fields: [] });
      else draft.set(field, "upload", { collections: { [slug]: { fields: [] } } });
    } else if (Object.keys(nodes).length === 1) draft.set(field, "upload", undefined);
    else draft.set(upload!.collections as Obj, slug, undefined);
  }
</script>

<fieldset class="plain">
  <legend>{t("builder.settings.tools")}</legend>
  <Check label={t("builder.settings.allTools")} checked={all} onchange={(v) => draft.set(field, "features", v ? undefined : [...FEATURES])} />
  {#each GROUPS as list, gi (gi)}
    <div class="tools">
      {#each list as x (x)}
        {@const why = inUse(x)}
        <Check
          label={featureLabel[x]()}
          checked={on.includes(x)}
          disabled={!!why}
          describedby={why ? `${uid}-${why}` : undefined}
          onchange={(v) => tool(x, v)}
        />
      {/each}
    </div>
  {/each}
  {#each [...new Set(FEATURES.map(inUse))].filter((w) => !!w) as why (why)}
    <p class="why" id="{uid}-{why}">{WHY[why!]()}</p>
  {/each}
</fieldset>
{#if relationTo.length || on.some((x) => LINKING.includes(x))}
  <fieldset class="plain">
    <legend>{t("builder.settings.linksTo")}</legend>
    <div class="tools">
      {#each collections as e (e.schema.slug)}
        {@const why = !!nodes[e.schema.slug]}
        <Check
          label={labelOf(e.schema).plural}
          value={e.schema.slug}
          checked={relationTo.includes(e.schema.slug)}
          disabled={why}
          describedby={why ? `${uid}-to-${e.schema.slug}` : undefined}
          onchange={(v) => link(e.schema.slug, v)}
        />
      {/each}
    </div>
    {#each collections.filter((e) => nodes[e.schema.slug]) as e (e.schema.slug)}
      <p class="why" id="{uid}-to-{e.schema.slug}">{t("builder.settings.targetFiles", { collection: labelOf(e.schema).plural })}</p>
    {/each}
    <p class="hint">{t("builder.settings.createFirst")}</p>
  </fieldset>
{/if}
{#if blocks.length || on.includes("block")}
  <BlockTypes {draft} {field} {stored} legend={t("builder.settings.textBlocks")} />
{/if}
{#if field.upload || (on.includes("upload") && withFiles.length)}
  <fieldset class="plain">
    <legend>{t("builder.settings.textFiles")}</legend>
    <div class="tools">
      {#each withFiles as e (e.schema.slug)}
        <Check label={labelOf(e.schema).plural} value={e.schema.slug} checked={!!nodes[e.schema.slug]} onchange={(v) => files(e.schema.slug, v)} />
      {/each}
    </div>
  </fieldset>
{:else if on.includes("upload")}
  <p class="hint">{t("builder.settings.filesHint")}</p>
{/if}

<style>
  .plain {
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
  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 0.375rem 1.25rem;
  }
  /* A gap between the toolbar's groups, as the toolbar draws them. */
  .tools + .tools {
    margin-top: 0.625rem;
    padding-top: 0.625rem;
    border-top: 1px dashed var(--c-line);
  }
  .plain > :global(.check) {
    margin-bottom: 0.625rem;
  }
  .why {
    margin: 0.375rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .hint {
    margin: 0.375rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
</style>
