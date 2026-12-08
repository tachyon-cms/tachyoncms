<script lang="ts">
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import { apiName, choiceHint, choiceName, familyName, offered, reservedAt, shortForm, type Family } from "./types.ts";

  // The type picker and the least each type needs (D7). Add field hands the new field to the
  // caller, which appends it, closes this and moves focus to the new row's Label; Cancel only
  // closes, and focus goes back to the opener.
  let {
    place,
    world,
    taken,
    to,
    schema,
    list,
    onadd,
    onclose,
  }: {
    place: { top: boolean; inList: boolean; global: boolean };
    world: SchemaEntry[];
    /** The names the new field can't have: its siblings' and the level's reserved ones. */
    taken: string[];
    /** What it's added to, as the title says it: "Posts", "SEO". */
    to: string;
    /** The content type being edited, for the slug's source, a join's target and a virtual's link. */
    schema?: Schema;
    /** The list the field goes into, for the level's reserved names. */
    list?: Field[];
    onadd: (f: Field) => void;
    onclose: () => void;
  } = $props();
  const uid = $props.id();

  const FAMILIES: Family[] = ["basic", "choices", "content", "layout", "advanced"];
  const choices = $derived(offered(place, world));
  let picked = $state("text");
  const choice = $derived(choices.find((c) => c.choice.id === picked)!.choice);
  const form = $derived(shortForm(choice));
  const layout = $derived(["row", "collapsible", "tabs"].includes(choice.kind));
  const named = $derived(!layout);
  const canRequire = $derived(named && choice.kind !== "join" && !choice.virtual);

  let label = $state("");
  let custom = $state<string | null>(null);
  let required = $state(false);
  const reserved = $derived(schema && list ? reservedAt(schema, list) : []);
  const name = $derived(custom ?? apiName(label, [...taken, ...reserved]));

  // Short forms.
  let choicesText = $state("");
  let targets = $state<string[]>([]);
  let from = $state("");
  let blockMode = $state<"new" | "shared">("new");
  let blockLabel = $state("");
  let sharedBlock = $state("");
  let joinFrom = $state("");
  let joinOn = $state("");
  let link = $state("");
  let readField = $state("");

  const isCollection = (s: Schema) => (s.kind ?? "collection") === "collection";
  const holdsFiles = (s: Schema) => s.upload === true || (typeof s.upload === "object" && s.upload !== null);
  const linkable = $derived(world.filter((e) => isCollection(e.schema) && (choice.kind !== "upload" || holdsFiles(e.schema))));
  const shared = $derived(world.filter((e) => e.schema.kind === "block"));
  const targetsOf = (f: Field): string[] => (typeof f.relationTo === "string" ? [f.relationTo] : Array.isArray(f.relationTo) ? (f.relationTo as string[]) : []);

  /** Data fields at a level with their paths, through layout and into groups and named tabs. */
  function paths(fields: Field[], prefix = ""): [string, Field][] {
    return fields.flatMap((f): [string, Field][] => {
      if (f.type === "row" || f.type === "collapsible") return paths(f.fields ?? [], prefix);
      if (f.type === "tabs") return (f.tabs ?? []).flatMap((tab) => (tab.name ? paths(tab.fields, `${prefix}${tab.name}.`) : paths(tab.fields, prefix)));
      if (!f.name) return [];
      const here: [string, Field] = [prefix + f.name, f];
      return f.type === "group" ? [here, ...paths(f.fields ?? [], `${prefix}${f.name}.`)] : [here];
    });
  }
  const isLink = (f: Field) => f.type === "relationship" || f.type === "upload";
  const single = (f: Field) => f.hasMany !== true && f.multiple !== true && typeof f.virtual !== "string";
  // A slug is made from a top-level single text field.
  const sources = $derived(paths(schema?.fields ?? []).filter(([p, f]) => !p.includes(".") && f.type === "text" && single(f)));
  // A join lists another collection's documents whose link field points here.
  const joins = $derived(
    world
      .filter((e) => isCollection(e.schema) && schema?.slug)
      .map((e) => [e, paths(e.schema.fields).filter(([, f]) => isLink(f) && targetsOf(f).includes(schema!.slug))] as const)
      .filter(([, on]) => on.length),
  );
  const joinFields = $derived(joins.find(([e]) => e.schema.slug === joinFrom)?.[1] ?? []);
  // A virtual reads through a single link to one collection, into a stored field holding one value.
  const links = $derived(paths(schema?.fields ?? []).filter(([, f]) => isLink(f) && single(f) && typeof f.relationTo === "string"));
  const READABLE = ["text", "textarea", "number", "checkbox", "boolean", "date", "email", "url", "code", "json", "point", "select", "radio", "slug"];
  const readable = $derived.by(() => {
    const f = links.find(([p]) => p === link)?.[1];
    const there = world.find((e) => e.schema.slug === f?.relationTo)?.schema;
    return there ? paths(there.fields).filter(([, g]) => READABLE.includes(g.type) && single(g)) : [];
  });

  // A short form's first choice, picked for you while it's the obvious one.
  $effect(() => {
    if (!sources.some(([p]) => p === from)) from = sources[0]?.[0] ?? "";
    if (!joins.some(([e]) => e.schema.slug === joinFrom)) joinFrom = joins[0]?.[0].schema.slug ?? "";
    if (!joinFields.some(([p]) => p === joinOn)) joinOn = joinFields[0]?.[0] ?? "";
    if (!links.some(([p]) => p === link)) link = links[0]?.[0] ?? "";
    if (!readable.some(([p]) => p === readField)) readField = readable[0]?.[0] ?? "";
    if (!shared.some((e) => e.schema.slug === sharedBlock)) sharedBlock = shared[0]?.schema.slug ?? "";
  });
  $effect(() => {
    if (linkable.length === 1 && !targets.length) targets = [linkable[0].schema.slug];
  });

  // Checked from the first Add field on, so each error goes as soon as it's fixed.
  let tried = $state(false);
  const errors = $derived(tried ? check() : {});
  const missing = (what: string) => `${what} ${t("check.required")}`;

  /** A block type's slug from its label: lowercase words joined by `_`. */
  function blockSlug(text: string): string {
    const words = text.normalize("NFD").toLowerCase().match(/[a-z0-9]+/g) ?? [];
    const slug = words.join("_").slice(0, 64);
    return !slug ? "block" : /^\d/.test(slug) ? `block_${slug}`.slice(0, 64) : slug;
  }

  function check(): Record<string, string> {
    const out: Record<string, string> = {};
    if (choice.kind !== "row" && !label.trim()) out.label = missing(labelText);
    if (named && custom !== null) {
      if (!/^[a-zA-Z][a-zA-Z0-9_]{0,63}$/.test(custom)) out.name = t("builder.check.fieldName");
      else if (reserved.includes(custom)) out.name = t("builder.check.reservedName");
      else if (taken.includes(custom)) out.name = t("builder.check.duplicateName");
    }
    if (form.includes("options") && !options().length) out.options = missing(t("builder.add.choices"));
    if (form.includes("relationTo") && !targets.length) out.relationTo = t("builder.check.linkTarget");
    if (form.includes("blocks")) {
      if (blockMode === "new" && !blockLabel.trim()) out.blockLabel = missing(t("builder.add.blockLabel"));
      if (blockMode === "shared" && !sharedBlock) out.blockLabel = t("builder.check.blockRef");
    }
    if (form.includes("collection") && !joinOn) out.join = t("builder.check.joinTarget");
    if (form.includes("virtual") && !readField) out.virtual = t("builder.add.noLink");
    return out;
  }

  const options = () => [...new Set(choicesText.split("\n").map((s) => s.trim()))].filter(Boolean);

  function build(): Field {
    if (choice.kind === "row") return { type: "row", fields: [] };
    if (choice.kind === "collapsible") return { type: "collapsible", label: label.trim(), fields: [] };
    if (choice.kind === "tabs") return { type: "tabs", tabs: [{ label: label.trim(), fields: [] }] };
    const f: Field = { name, type: choice.kind, label: label.trim() };
    if (canRequire && required) f.required = true;
    if (form.includes("options")) f.options = options();
    if (form.includes("relationTo")) f.relationTo = targets.length === 1 ? targets[0] : [...targets];
    if (form.includes("from") && from) f.from = from;
    if (form.includes("blocks"))
      f.blocks = [blockMode === "new" ? { slug: blockSlug(blockLabel), labels: { singular: blockLabel.trim(), plural: blockLabel.trim() }, fields: [] } : { blockRef: sharedBlock }];
    if (form.includes("collection")) Object.assign(f, { collection: joinFrom, on: joinOn });
    if (choice.virtual) {
      // The field takes the kind of what it reads, and a choice's options with it (D8c).
      const there = readable.find(([p]) => p === readField)![1];
      f.type = there.type === "checkbox" ? "boolean" : there.type;
      if (there.options) f.options = $state.snapshot(there.options);
      if (there.dateOnly === true) f.dateOnly = true;
      f.virtual = `${link}.${readField}`;
    }
    return f;
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    tried = true;
    const first = Object.keys(errors)[0];
    if (!first) return onadd(build());
    await tick();
    const at = document.querySelector<HTMLElement>(`[aria-describedby~="${uid}-${first}-err"]`);
    (at instanceof HTMLFieldSetElement ? at.querySelector("input") : at)?.focus();
  }

  async function change() {
    custom = name;
    await tick();
    document.getElementById(`${uid}-name`)?.focus();
  }

  const err = (key: string) => (errors[key] ? { "aria-invalid": "true" as const, "aria-describedby": `${uid}-${key}-err` } : {});
  const labelText = $derived(choice.kind === "collapsible" ? t("builder.add.sectionTitle") : choice.kind === "tabs" ? t("builder.add.firstTab") : t("builder.add.label"));
</script>

{#snippet problem(key: string)}
  {#if errors[key]}<p id="{uid}-{key}-err" class="field-error">{errors[key]}</p>{/if}
{/snippet}

<Dialog title={t("builder.add.heading", { name: to })} wide>
  <form novalidate onsubmit={submit}>
    <div class="families">
      {#each FAMILIES as fam (fam)}
        {@const here = choices.filter((c) => c.choice.family === fam)}
        {#if here.length}
          <fieldset>
            <legend>{familyName(fam)}</legend>
            <div class="types">
              {#each here as { choice: c, reason } (c.id)}
                <div class="type" class:off={!!reason}>
                  <input
                    type="radio"
                    id="{uid}-t-{c.id}"
                    name="{uid}-type"
                    value={c.id}
                    bind:group={picked}
                    disabled={!!reason}
                    aria-describedby="{uid}-t-{c.id}-hint"
                  />
                  <label for="{uid}-t-{c.id}">{choiceName(c)}</label>
                  <span id="{uid}-t-{c.id}-hint" class="desc">{reason ?? choiceHint(c)}</span>
                </div>
              {/each}
            </div>
          </fieldset>
        {/if}
      {/each}
    </div>

    <div class="details">
      {#if choice.kind !== "row"}
        <label for="{uid}-label">{labelText}</label>
        <input id="{uid}-label" type="text" bind:value={label} required {...err("label")} />
        {@render problem("label")}
      {/if}
      {#if named}
        {#if custom === null}
          <p class="name">
            {t("builder.add.nameIs")} <code>{name}</code>
            <button type="button" class="link" onclick={change}>{t("builder.add.change")}</button>
          </p>
        {:else}
          <label for="{uid}-name">{t("builder.add.name")}</label>
          <input id="{uid}-name" type="text" class="mono" bind:value={custom} spellcheck="false" autocomplete="off" {...err("name")} />
          {@render problem("name")}
        {/if}
      {/if}
      {#if canRequire}
        <p class="check"><label><input type="checkbox" bind:checked={required} /> {t("builder.add.required")}</label></p>
      {/if}

      {#if form.includes("options")}
        <label for="{uid}-options">{t("builder.add.choices")}</label>
        <textarea id="{uid}-options" rows="4" bind:value={choicesText} aria-describedby="{uid}-options-hint{errors.options ? ` ${uid}-options-err` : ''}" aria-invalid={errors.options ? "true" : undefined}
        ></textarea>
        <p id="{uid}-options-hint" class="hint">{t("builder.add.choicesHint")}</p>
        {@render problem("options")}
      {/if}

      {#if form.includes("relationTo")}
        <fieldset class="plain" aria-describedby={errors.relationTo ? `${uid}-relationTo-err` : undefined}>
          <legend>{choice.kind === "upload" ? t("builder.add.filesFrom") : t("builder.add.linksTo")}</legend>
          {#each linkable as e (e.schema.slug)}
            <p class="check"><label><input type="checkbox" value={e.schema.slug} bind:group={targets} /> {labelOf(e.schema).plural}</label></p>
          {/each}
        </fieldset>
        {@render problem("relationTo")}
      {/if}

      {#if form.includes("from") && sources.length}
        <label for="{uid}-from">{t("builder.add.madeFrom")}</label>
        <select id="{uid}-from" bind:value={from}>
          {#each sources as [p, f] (p)}<option value={p}>{fieldLabel(f)}</option>{/each}
        </select>
      {/if}

      {#if form.includes("blocks")}
        <fieldset class="plain">
          <legend>{t("builder.add.firstBlock")}</legend>
          <p class="check"><label><input type="radio" name="{uid}-block" value="new" bind:group={blockMode} /> {t("builder.add.newBlock")}</label></p>
          {#if shared.length}
            <p class="check"><label><input type="radio" name="{uid}-block" value="shared" bind:group={blockMode} /> {t("builder.add.sharedBlock")}</label></p>
          {/if}
        </fieldset>
        {#if blockMode === "new"}
          <label for="{uid}-blockLabel">{t("builder.add.blockLabel")}</label>
          <input id="{uid}-blockLabel" type="text" bind:value={blockLabel} {...err("blockLabel")} />
        {:else}
          <label for="{uid}-shared">{t("builder.add.sharedPick")}</label>
          <select id="{uid}-shared" bind:value={sharedBlock} {...err("blockLabel")}>
            {#each shared as e (e.schema.slug)}<option value={e.schema.slug}>{labelOf(e.schema).singular}</option>{/each}
          </select>
        {/if}
        {@render problem("blockLabel")}
      {/if}

      {#if form.includes("collection")}
        {#if joins.length}
          <label for="{uid}-join">{t("builder.add.joinFrom")}</label>
          <select id="{uid}-join" bind:value={joinFrom}>
            {#each joins as [e] (e.schema.slug)}<option value={e.schema.slug}>{labelOf(e.schema).plural}</option>{/each}
          </select>
          <label for="{uid}-on">{t("builder.add.joinOn")}</label>
          <select id="{uid}-on" bind:value={joinOn}>
            {#each joinFields as [p, f] (p)}<option value={p}>{fieldLabel(f)}</option>{/each}
          </select>
        {:else}
          <p class="hint" id="{uid}-join-err">{t("builder.check.joinTarget")}</p>
        {/if}
      {/if}

      {#if form.includes("virtual")}
        {#if links.length}
          <label for="{uid}-link">{t("builder.add.virtualLink")}</label>
          <select id="{uid}-link" bind:value={link}>
            {#each links as [p, f] (p)}<option value={p}>{fieldLabel(f)}</option>{/each}
          </select>
          <label for="{uid}-read">{t("builder.add.virtualField")}</label>
          <select id="{uid}-read" bind:value={readField} {...err("virtual")}>
            {#each readable as [p, f] (p)}<option value={p}>{fieldLabel(f)}</option>{/each}
          </select>
          {@render problem("virtual")}
        {:else}
          <p class="hint" id="{uid}-virtual-err">{t("builder.add.noLink")}</p>
        {/if}
      {/if}
    </div>

    <div class="dialog-actions">
      <button type="submit" class="primary">{t("builder.add.submit")}</button>
      <button type="button" onclick={onclose}>{t("session.cancel")}</button>
    </div>
  </form>
</Dialog>

<style>
  fieldset {
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  .families {
    display: grid;
    gap: 1rem;
  }
  legend {
    padding: 0;
    margin-bottom: 0.375rem;
    font-weight: 600;
  }
  .families legend {
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  .types {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(13.5rem, 1fr));
    gap: 0.375rem;
  }
  /* The whole card picks the type: the label stretches over it. */
  .type {
    position: relative;
    display: grid;
    grid-template-columns: auto 1fr;
    column-gap: 0.5rem;
    align-items: baseline;
    align-content: start;
    padding: 0.5rem 0.625rem;
    border: 1px solid var(--c-line);
    border-radius: 6px;
  }
  .type:has(input:checked) {
    border-color: var(--c-accent);
    background: var(--c-accent-soft);
  }
  .type:has(input:focus-visible) {
    outline: 2px solid var(--c-focus);
    outline-offset: 1px;
  }
  .type input {
    position: relative;
    z-index: 1;
    margin: 0;
  }
  .type label {
    margin: 0;
    cursor: pointer;
  }
  .type label::after {
    content: "";
    position: absolute;
    inset: 0;
  }
  .type.off label {
    cursor: not-allowed;
    color: var(--c-muted);
  }
  .desc {
    grid-column: 2;
    font-size: 0.8125rem;
    color: var(--c-muted);
  }
  .details {
    margin-top: 1.25rem;
    padding-top: 0.25rem;
    border-top: 1px solid var(--c-line);
  }
  .details > fieldset {
    margin-top: 1rem;
  }
  .name {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.25rem 0.5rem;
    margin: 0.5rem 0 0;
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  code,
  .mono {
    font-family: var(--font-mono);
    color: var(--c-text);
    overflow-wrap: anywhere;
  }
  button.link {
    min-height: 1.5rem;
    padding: 0 0.25rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  .check {
    margin: 0.75rem 0 0;
  }
  .check label {
    display: inline-flex;
    align-items: center;
    gap: 0.5rem;
    margin: 0;
    min-height: 1.5rem;
    font-weight: 400;
  }
  .check input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
  }
  textarea {
    box-sizing: border-box;
    width: 100%;
    padding: 0.5rem 0.625rem;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    font: inherit;
    background: var(--c-surface);
    color: var(--c-text);
  }
  textarea[aria-invalid="true"],
  select[aria-invalid="true"] {
    border-color: var(--c-danger);
  }
  .dialog-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1.5rem;
  }
</style>
