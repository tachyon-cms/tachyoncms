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
  import { applyDefaults, blockFields, defaultsToCaller, type LinkCache } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import { titleField } from "#lib/schema/title.ts";
  import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
  import { carry } from "./carry.ts";
  import type { Draft } from "./draft.svelte.ts";
  import { inSentence } from "./types.ts";

  // The editor view (D10): the real edit form, drawn from the draft, so the builder shows what a
  // writer will see. Reads are real; nothing typed here is ever sent.
  let {
    draft,
    world,
    baseline,
    selected,
    onselect,
    hidden = false,
  }: { draft: Draft; world: SchemaEntry[]; baseline: SchemaEntry | null; selected: Field | null; onselect: (f: Field) => void; hidden?: boolean } = $props();

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

  // What's drawn: a copy of the draft as it stood at the last pause in typing, with each of its
  // objects mapped back to the draft's own, so a field drawn here can select its row.
  let shown = $state.raw<{ schema: Schema; live: WeakMap<object, Field> }>();
  let form = $state.raw<Form>();
  let schemas = $state.raw<SchemaEntry[]>([]);
  // The checks run on blur, by data path, until the field is edited or gone.
  const errors = new SvelteMap<string, string[]>();
  // The kind of field each of those messages is for.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- read only beside `errors`
  const checked = new Map<string, string>();
  // A key for each of the draft's fields that follows it as it moves (FormContext.key).
  const ids = new WeakMap<object, number>();
  let nextId = 0;
  let view = $state<HTMLElement>();

  const kind = $derived(draft.schema.kind ?? "collection");
  const label = $derived(labelOf(draft.schema));
  const name = $derived(kind === "collection" ? label.plural : label.singular);
  const inline = $derived(inSentence(label.singular));

  /** Pairs each object in `copy` with the one at the same place in `live`. */
  function pair(copy: unknown, live: unknown, out: WeakMap<object, Field>) {
    if (typeof copy !== "object" || copy === null || typeof live !== "object" || live === null) return;
    if (!Array.isArray(copy)) out.set(copy, live as Field);
    for (const [k, v] of Object.entries(copy)) pair(v, (live as Obj)[k], out);
  }

  /** The fields the form holds: a shared block's are one row of a Flexible content field. */
  const formFields = (s: Schema): Field[] =>
    s.kind === "block" ? [{ name: "sample", type: "blocks", label: labelOf(s).plural, blocks: [{ blockRef: s.slug }] }] : s.fields;

  /** The field at data path `path` in `fields`, through groups and list rows. */
  function fieldAt(fields: Field[], steps: string[], value: unknown, list: SchemaEntry[]): Field | undefined {
    const [name, ...rest] = steps;
    const f = dataFields(fields).find((x) => x.name === name);
    if (!f || !rest.length) return f;
    const v = isObj(value) ? value[name] : undefined;
    if (f.type === "group") return fieldAt(f.fields ?? [], rest, v, list);
    if (f.type !== "array" && f.type !== "blocks") return undefined;
    const [i, ...more] = rest;
    const row = Array.isArray(v) ? v[Number(i)] : undefined;
    const inner = f.type === "array" ? f.fields : blockFields(f, isObj(row) ? row.blockType : undefined, list);
    return more.length && inner ? fieldAt(inner, more, row, list) : undefined;
  }

  function derive() {
    const schema = $state.snapshot(draft.schema) as Schema;
    const before = schemas;
    const live = new WeakMap<object, Field>();
    pair(schema, draft.schema, live);
    const entry: SchemaEntry = { id: "draft", schemaVersion: draft.version, schema, builtin: baseline?.builtin ?? false, dataOnly: baseline?.dataOnly ?? [] };
    // The stored list, with the draft in place of what's stored for it.
    schemas = [...world.filter((e) => e.id !== baseline?.id && e.schema.slug !== schema.slug), entry];
    const fields = formFields(schema);
    const was = form && shown ? ($state.snapshot(form.values) as Obj) : null;
    // A shared block's rows are carried by its own fields, so a new slug keeps them too.
    const typed =
      !was || !shown
        ? null
        : schema.kind === "block"
          ? {
              sample: (Array.isArray(was.sample) ? was.sample : []).filter(isObj).map((row) => ({
                ...Object.fromEntries(["id", "blockName"].filter((k) => Object.hasOwn(row, k)).map((k) => [k, row[k]])),
                blockType: schema.slug,
                ...carry(shown!.schema.fields, schema.fields, row, before, schemas),
              })),
            }
          : carry(formFields(shown.schema), fields, was, before, schemas);
    const start = typed ?? (schema.kind === "block" ? { sample: [{ blockType: schema.slug }] } : null);
    const formEntry = schema.kind === "block" ? { ...entry, schema: { slug: "", fields }, dataOnly: [] } : entry;
    // A global is only ever edited; its first save makes it. Either way it starts from defaults.
    const next =
      schema.kind === "global"
        ? createForm(formEntry, applyDefaults([...fields, ...formEntry.dataOnly], start ?? {}, schemas), "edit", () => schemas)
        : createForm(formEntry, start, "create", () => schemas);
    for (const [k, v] of form?.links ?? []) next.links.set(k, v);
    // A message for a field that's gone, or is another kind now, goes with it.
    for (const path of [...errors.keys()])
      if (fieldAt(fields, path.split("."), next.values, schemas)?.type !== checked.get(path)) errors.delete(path);
    [shown, form] = [{ schema, live }, next];
  }

  // Drawn at once, then again at each pause of 150 ms in the draft's changes. Hidden, it
  // draws nothing, and draws at once when shown again.
  let drawn = false;
  $effect(() => {
    // Every key of the draft, so any change runs this.
    JSON.stringify(draft.schema);
    void [world, baseline, draft.version];
    if (hidden) {
      drawn = false;
      return;
    }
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
    checked.set(path, f.type);
    if (message) errors.set(path, [message]);
    else errors.delete(path);
  }

  const empty: LinkCache = new Map();
  const context: FormContext = {
    get mode() {
      return shown?.schema.kind === "global" ? "edit" : "create";
    },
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
    sample: {
      get writesOff() {
        return t("builder.view.writesOff", { plural: inSentence(label.plural) });
      },
      join: (plural) => t("builder.view.join", { plural }) },
    frame,
    key(f, i) {
      const live = shown?.live.get(f);
      if (!live) return i;
      let id = ids.get(live);
      if (id === undefined) ids.set(live, (id = nextId++));
      // A field of another kind is another editor, drawn afresh.
      return `${id}:${f.type}`;
    },
  };
  setContext(FORM, context);

  const fields = $derived(shown ? formFields(shown.schema) : []);
  const columns = $derived(splitSidebar(fields));
  const url = $derived(shown && shown.schema.kind !== "global" && shown.schema.kind !== "block" && typeof shown.schema.url === "string" ? shown.schema.url : null);
  const titleAt = $derived(shown ? columns.main.findIndex((f) => f.name === titleField(shown!.schema)) + 1 : 0);

  /** The selected field, brought into sight: in the view's own scroll box when it has one, so
   * the page stays where the settings are; else the page moves as little as it can. */
  function bring() {
    const el = view?.querySelector(".frame.selected");
    if (!el || !view) return false;
    if (view.scrollHeight <= view.clientHeight) el.scrollIntoView({ block: "nearest" });
    else {
      const top = el.getBoundingClientRect().top - view.getBoundingClientRect().top + view.scrollTop - 16;
      const still = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
      view.scrollTo({ top, behavior: still ? "instant" : "smooth" });
    }
    return true;
  }
  // A row picked in the list, once its frame is drawn (a field just added has none until the
  // next redraw). Not again at each redraw: the page would move under the person's pointer.
  let brought: Field | null = null;
  $effect(() => {
    if (!selected) brought = null;
    if (!selected || !shown || selected === brought) return;
    const picked = selected;
    void tick().then(() => {
      if (picked === selected && bring()) brought = picked;
    });
  });
  // Shown again, as its tab opens: the selection comes into sight then.
  $effect(() => {
    if (!view || typeof ResizeObserver === "undefined") return;
    let was = 0;
    const watch = new ResizeObserver(([e]) => {
      if (e.contentRect.height && !was) bring();
      was = e.contentRect.height;
    });
    watch.observe(view);
    return () => watch.disconnect();
  });
</script>

{#snippet frame(f: Field, path: string, editor: Snippet)}
  {@const row = shown?.live.get(f)}
  <div class="frame" class:selected={!!row && row === selected} data-frame onfocusout={(e) => check(e, f, path)}>
    {@render editor()}
    <!-- After the field's own controls, so Tab reaches it last. -->
    {#if row}<button type="button" class="edit" onclick={() => onselect(row)}>{t("builder.view.editField")} <span class="vh">{fieldLabel(f)}</span></button>{/if}
  </div>
{/snippet}

<!-- Hidden, not gone, on the Settings tab: what's typed in the sample stays. -->
<section aria-label={t("builder.view.label", { name })} class="view" {hidden} bind:this={view}>
  {#if shown && form}
    <!-- Says which pane this is where it sits beside or under the list. -->
    <p class="hint" aria-hidden="true">{t("builder.tab.view")}</p>
    <h2>{kind === "collection" ? t("edit.addNew", { label: inline }) : label.singular}</h2>
    {#if url}
      <Fields fields={columns.main.slice(0, titleAt)} path="" bind:value={form.values} />
      <Permalink fields={[...shown.schema.fields, ...(baseline?.dataOnly ?? [])]} {url} values={form.values} mode="create" />
      <Fields fields={columns.main.slice(titleAt)} path="" bind:value={form.values} />
    {:else}
      <Fields fields={columns.main} path="" bind:value={form.values} />
    {/if}
    {#each columns.sidebar as f, i (context.key?.(f, i) ?? i)}
      {#if conditionHolds(f, [], form.values)}
        <div class="sidebox"><Fields fields={[f]} path="" bind:value={form.values} /></div>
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
  h2 {
    margin: 0.25rem 0 1.25rem;
    font-size: 1.25rem;
    overflow-wrap: anywhere;
  }
  .frame {
    position: relative;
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
  /* No hover on touch: always there. */
  @media (hover: none), (any-pointer: coarse) {
    .edit {
      opacity: 1;
    }
  }
  /* A long label wraps short of the button. */
  .frame > :global(.at > .field > label),
  .frame > :global(.at > .field > fieldset > legend) {
    padding-right: 7rem;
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
</style>
