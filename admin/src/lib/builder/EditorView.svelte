<script lang="ts">
  import "./text.ts";
  import { type Snippet, setContext, tick, untrack } from "svelte";
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import Permalink from "#lib/edit/Permalink.svelte";
  import PublishBox from "#lib/edit/PublishBox.svelte";
  import Fields from "#lib/fields/Fields.svelte";
  import { isLayout, splitSidebar } from "#lib/fields/layout.ts";
  import { adminOf, FORM, type FormContext } from "#lib/fields/props.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { conditionHolds } from "#lib/form/conditions.ts";
  import { createForm, type Form } from "#lib/form/form.svelte.ts";
  import { defaultsToCaller, type LinkCache } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { titleField } from "#lib/schema/title.ts";
  import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
  import type { Draft } from "./draft.svelte.ts";

  // The editor view (D10): the real edit form, drawn from the draft, so the builder shows what a
  // writer will see. Reads are real; nothing typed here is ever sent.
  let {
    draft,
    world,
    baseline,
    selected,
    onselect,
  }: { draft: Draft; world: SchemaEntry[]; baseline: SchemaEntry | null; selected: Field | null; onselect: (f: Field) => void } = $props();

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

  // What's drawn: a copy of the draft as it stood at the last pause in typing, with each of its
  // objects mapped back to the draft's own, so a field drawn here can select its row.
  let shown = $state.raw<{ schema: Schema; live: WeakMap<object, Field> }>();
  let form = $state.raw<Form>();
  let schemas = $state.raw<SchemaEntry[]>([]);
  // The checks run on blur, by data path, until the field is edited.
  const errors = new SvelteMap<string, string[]>();
  let view = $state<HTMLElement>();

  const kind = $derived(draft.schema.kind ?? "collection");
  const label = $derived(labelOf(draft.schema));
  const name = $derived(kind === "collection" ? label.plural : label.singular);
  // In a sentence: "Add new post", but "Add new FAQ".
  const inline = $derived(/^.[a-z]/.test(label.singular) ? label.singular.charAt(0).toLowerCase() + label.singular.slice(1) : label.singular);

  /** Pairs each object in `copy` with the one at the same place in `live`. */
  function pair(copy: unknown, live: unknown, out: WeakMap<object, Field>) {
    if (typeof copy !== "object" || copy === null || typeof live !== "object" || live === null) return;
    if (!Array.isArray(copy)) out.set(copy, live as Field);
    for (const [k, v] of Object.entries(copy)) pair(v, (live as Obj)[k], out);
  }

  /** What was typed under `old` that still fits `now`: the same name holding the same kind. */
  function carry(old: Field[], now: Field[], values: Obj): Obj {
    const out: Obj = {};
    for (const f of dataFields(now)) {
      const o = f.name ? dataFields(old).find((x) => x.name === f.name) : undefined;
      if (!o || o.type !== f.type || !Object.hasOwn(values, f.name!)) continue;
      const v = values[f.name!];
      out[f.name!] = f.type === "group" && isObj(v) ? carry(o.fields ?? [], f.fields ?? [], v) : v;
    }
    return out;
  }

  /** The fields the form holds: a shared block's are one row of a Flexible content field. */
  const formFields = (s: Schema): Field[] =>
    s.kind === "block" ? [{ name: "sample", type: "blocks", label: labelOf(s).plural, blocks: [{ blockRef: s.slug }] }] : s.fields;

  function derive() {
    const schema = $state.snapshot(draft.schema) as Schema;
    const live = new WeakMap<object, Field>();
    pair(schema, draft.schema, live);
    const entry: SchemaEntry = { id: "draft", schemaVersion: draft.version, schema, builtin: baseline?.builtin ?? false, dataOnly: baseline?.dataOnly ?? [] };
    // The stored list, with the draft in place of what's stored for it.
    schemas = [...world.filter((e) => e.id !== baseline?.id && e.schema.slug !== schema.slug), entry];
    const fields = formFields(schema);
    const typed = form && shown ? carry(formFields(shown.schema), fields, $state.snapshot(form.values) as Obj) : null;
    const start = typed ?? (schema.kind === "block" ? { sample: [{ blockType: schema.slug }] } : null);
    const next = createForm(schema.kind === "block" ? { ...entry, schema: { slug: "", fields }, dataOnly: [] } : entry, start, "create", () => schemas);
    for (const [k, v] of form?.links ?? []) next.links.set(k, v);
    [shown, form] = [{ schema, live }, next];
  }

  // Drawn at once, then again at each pause of 150 ms in the draft's changes.
  let drawn = false;
  $effect(() => {
    // Every key of the draft, so any change runs this.
    JSON.stringify(draft.schema);
    void [world, baseline, draft.version];
    if (!drawn) {
      drawn = true;
      untrack(derive);
      return;
    }
    const timer = setTimeout(derive, 150);
    return () => clearTimeout(timer);
  });

  const at = (obj: unknown, path: string) => path.split(".").reduce<unknown>((v, k) => (v as Obj | undefined)?.[k], obj);

  /** Focus leaving a field: its checks, as a writer gets them on save. */
  function check(e: FocusEvent, f: Field, path: string) {
    const frame = e.currentTarget as HTMLElement;
    if ((e.target as Element).closest("[data-frame]") !== frame) return;
    if (e.relatedTarget instanceof Node && frame.contains(e.relatedTarget)) return;
    // Filled by the server on create, so nothing a writer types is missing.
    if (isLayout(f) || !f.name || !form || defaultsToCaller(f) || (f.type === "slug" && f.from)) return;
    const message = clientCheck(f, at(form.values, path), { draft: false });
    if (message) errors.set(path, [message]);
    else errors.delete(path);
  }

  const empty: LinkCache = new Map();
  const context: FormContext = {
    mode: "create",
    get links() {
      return form?.links ?? empty;
    },
    get fields() {
      return shown?.schema.fields ?? [];
    },
    get schemas() {
      return schemas;
    },
    invalid: new SvelteMap(),
    open: new SvelteSet(),
    fieldState: (f, path) => ({
      readOnly: !!adminOf(f).readOnly || !!f.virtual,
      errors: errors.get(path) ?? [],
      access: { create: true, update: true },
    }),
    doc: () => form?.values ?? {},
    errorPaths: () => [...errors.keys()],
    edited(path) {
      for (const k of errors.keys()) if (k === path || k.startsWith(`${path}.`)) errors.delete(k);
    },
    sample: { writesOff: t("builder.view.writesOff"), join: (plural) => t("builder.view.join", { plural }) },
    frame,
  };
  setContext(FORM, context);

  const fields = $derived(shown ? formFields(shown.schema) : []);
  const columns = $derived(splitSidebar(fields));
  const url = $derived(shown && shown.schema.kind !== "global" && shown.schema.kind !== "block" && typeof shown.schema.url === "string" ? shown.schema.url : null);
  const titleAt = $derived(shown ? columns.main.findIndex((f) => f.name === titleField(shown!.schema)) + 1 : 0);

  // A row picked in the list: its field here comes into view, in this pane only.
  $effect(() => {
    if (!selected || !shown) return;
    void tick().then(() => {
      const el = view?.querySelector(".frame.selected");
      if (!el || !view) return;
      const top = el.getBoundingClientRect().top - view.getBoundingClientRect().top + view.scrollTop - 16;
      const still = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
      view.scrollTo?.({ top, behavior: still ? "instant" : "smooth" });
    });
  });
</script>

{#snippet frame(f: Field, path: string, editor: Snippet)}
  {@const row = shown?.live.get(f)}
  <div class="frame" class:selected={!!row && row === selected} data-frame onfocusout={(e) => check(e, f, path)}>
    {@render editor()}
    <!-- After the field's own controls, so Tab reaches it last. -->
    {#if row}<button type="button" class="edit" onclick={() => onselect(row)}>{t("builder.view.editField")}</button>{/if}
  </div>
{/snippet}

<section aria-label={t("builder.view.label", { name })} class="view" bind:this={view}>
  {#if shown && form}
    <!-- Says which pane this is where it sits beside or under the list. -->
    <p class="caption" aria-hidden="true">{t("builder.tab.view")}</p>
    <h2>{kind === "collection" ? t("edit.addNew", { label: inline }) : label.singular}</h2>
    {#if url}
      <Fields fields={columns.main.slice(0, titleAt)} path="" bind:value={form.values} />
      <Permalink fields={[...shown.schema.fields, ...(baseline?.dataOnly ?? [])]} {url} values={form.values} mode="create" />
      <Fields fields={columns.main.slice(titleAt)} path="" bind:value={form.values} />
    {:else}
      <Fields fields={columns.main} path="" bind:value={form.values} />
    {/if}
    {#each columns.sidebar as f, i (i)}
      {#if conditionHolds(f, [], form.values)}
        <div class="box"><Fields fields={[f]} path="" bind:value={form.values} /></div>
      {/if}
    {/each}
    {#if kind !== "block"}
      <!-- Drawn as a writer sees it, every control in it off. -->
      <fieldset class="sample" disabled>
        <legend>{t("builder.view.sampleOnly")}</legend>
        <PublishBox
          mode={kind === "global" ? "edit" : "create"}
          label={kind === "global" ? label.singular : inline}
          global={kind === "global"}
          saving={false}
          disabled
          status=""
          mayTrash={false}
          ontrash={() => {}}
          drafts={shown.schema.versions?.drafts
            ? { state: "new", mayPublish: true, schedule: null, onpublish() {}, onunpublish() {}, onschedule() {}, oncancelschedule() {} }
            : undefined}
        />
      </fieldset>
    {/if}
  {/if}
</section>

<style>
  .view {
    min-width: 0;
    padding: 1rem 1.25rem 0.25rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-bg);
  }
  .caption {
    margin: 0 0 0.25rem;
    color: var(--c-muted);
    font-size: 0.8125rem;
  }
  h2 {
    margin: 0 0 1.25rem;
    font-size: 1.25rem;
    overflow-wrap: anywhere;
  }
  .frame {
    position: relative;
    border-radius: 4px;
  }
  .frame.selected {
    outline: 2px dashed var(--c-accent);
    outline-offset: 4px;
  }
  /* Out of the way until the field is pointed at or focus reaches it. */
  .edit {
    position: absolute;
    top: -0.25rem;
    right: 0;
    min-height: 1.5rem;
    padding: 0.125rem 0.5rem;
    font-size: 0.8125rem;
    opacity: 0;
  }
  .frame:hover > .edit,
  .edit:focus-visible {
    opacity: 1;
  }
  .box {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem 0;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  .sample {
    position: relative;
    margin: 0 0 1rem;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  /* A tag on the box's corner. */
  .sample legend {
    position: absolute;
    top: 0.75rem;
    right: 1rem;
    padding: 0 0.5rem;
    border: 1px dashed var(--c-border);
    border-radius: 999px;
    color: var(--c-muted);
    font-size: 0.8125rem;
  }
  @media (prefers-reduced-motion: no-preference) {
    .edit {
      transition: opacity 0.12s;
    }
  }
</style>
