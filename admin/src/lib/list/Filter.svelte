<script lang="ts">
  import { setContext, tick, untrack } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { request } from "#lib/api/client.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { FORM, type FormContext } from "#lib/fields/props.ts";
  import { schemaOf, searchable, searchQuery, targetsOf } from "#lib/fields/relationship.ts";
  import type { LinkCache } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import { applied, describe, draftOf, editorField, fromEditor, hasImagesOnly, IMAGES_ONLY, imagesOnlyBlocked, isFileSize, setImagesOnly, MAX_FILTERS, MAX_PICKS, operatorLabel, operatorsFor, overPicks, problem, toEditor, type Operator, type Row } from "./filters.ts";

  // The Filter button, the applied filters as chips, and the builder it opens (D11): one row
  // per condition, all of them ANDed, each value in the field's own editor.
  let {
    fields,
    rows,
    links,
    schemas,
    onapply,
  }: {
    fields: Field[];
    /** The filters applied now, from the address. */
    rows: Row[];
    /** The titles of linked documents, which the chips and the pickers share. */
    links: LinkCache;
    /** The schema list the pickers' targets are read from. */
    schemas: SchemaEntry[];
    /** Puts `rows` in the address; settles once the list is there. */
    onapply: (rows: Row[]) => Promise<void>;
  } = $props();

  type Draft = Row & { key: number; error?: string };

  const id = $props.id();
  const invalid: FormContext["invalid"] = new SvelteMap();
  // Outside a form, the editors still share the titles of what's picked.
  setContext<FormContext>(FORM, {
    mode: "edit",
    get links() {
      return links;
    },
    fields: [],
    get schemas() {
      return schemas;
    },
    invalid,
  });

  let open = $state(false);
  let drafts = $state<Draft[]>([]);
  let next = 0;
  let toggle = $state<HTMLButtonElement>();
  let builder = $state<HTMLFormElement>();
  let chips = $state<HTMLElement>();

  const fieldOf = (name: string) => fields.find((f) => f.name === name);
  // A one-press "Images only" where the files' type can be filtered: an upload collection.
  const images = $derived(fields.some((f) => f.builtin && f.name === IMAGES_ONLY.field));
  // Turning it on would take the list, or the open builder, past the most filters.
  const blocked = $derived(!hasImagesOnly(rows) && (imagesOnlyBlocked(rows) || (open && imagesOnlyBlocked(drafts))));
  const path = (d: Draft) => `filter-${d.key}`;
  const shape = (op: Operator) => (op === "set" || op === "unset" ? "none" : op === "in" ? "many" : "one");
  const plain = (d: Row): Row => (shape(d.op) === "none" ? { field: d.field, op: d.op } : { field: d.field, op: d.op, value: d.value });
  const fresh = (): Draft => {
    const f = fields[0];
    return { key: next++, field: f?.name ?? "", op: f ? operatorsFor(f)[0] : "equals" };
  };

  // A link named in the address has no title until it's read: each target is asked for the
  // ones it may hold, and what the caller can't read stays "(no access)".
  $effect(() => {
    const wanted: Record<string, string[]> = {};
    for (const r of rows) {
      const f = fieldOf(r.field);
      if (!f || (f.type !== "relationship" && f.type !== "upload")) continue;
      for (const v of Array.isArray(r.value) ? r.value : [r.value]) {
        if (typeof v !== "string") continue;
        for (const slug of targetsOf(f)) {
          // Untracked: a title arriving mustn't cancel the other asks still on their way.
          if (untrack(() => targetsOf(f).some((s) => links.has(`${s}:${v}`))) || !searchable(slug) || wanted[slug]?.includes(v)) continue;
          (wanted[slug] ??= []).push(v);
        }
      }
    }
    const ctl = new AbortController();
    // A page holds 100 at most.
    const asks = Object.entries(wanted).flatMap(([slug, all]) => Array.from({ length: Math.ceil(all.length / 100) }, (_, i) => [slug, all.slice(i * 100, i * 100 + 100)] as const));
    for (const [slug, ids] of asks) {
      const field = { name: "", type: "relationship", relationTo: slug };
      const query = { ...searchQuery(field, slug, "", schemas), where: { id: { in: ids } }, limit: ids.length };
      request<{ docs: ({ id: string } & Record<string, unknown>)[] }>("GET", slug === "users" ? "/api/users" : `/api/${encodeURIComponent(slug)}`, {
        query,
        signal: ctl.signal,
      })
        .then((a) => {
          const schema = schemaOf(slug, schemas);
          for (const d of a.docs) {
            const title = slug === "users" ? (typeof d.name === "string" && d.name.trim() ? d.name : t("fields.aUser")) : schema ? titleOf(schema, d) : d.id;
            links.set(`${slug}:${d.id}`, { title });
          }
        })
        // A chip without its title still works, and says "(no access)".
        .catch(() => {});
    }
    return () => ctl.abort();
  });

  async function show() {
    if (open) return close();
    drafts = rows.length ? rows.map((r) => ({ ...draftOf(r, fieldOf(r.field)), key: next++ })) : [fresh()];
    invalid.clear();
    open = true;
    await tick();
    builder?.querySelector<HTMLElement>("select")?.focus();
  }

  async function close() {
    open = false;
    await tick();
    toggle?.focus();
  }

  function pickField(d: Draft, name: string) {
    const f = fieldOf(name);
    if (!f) return;
    Object.assign(d, { field: name, op: operatorsFor(f)[0], value: undefined, error: undefined });
  }

  function pickOp(d: Draft, op: Operator) {
    // A value of the same shape carries over, so "is" to "is not" keeps what's typed.
    if (shape(op) !== shape(d.op)) d.value = undefined;
    d.op = op;
    d.error = undefined;
  }

  async function add() {
    drafts.push(fresh());
    await tick();
    rowEl(drafts.at(-1)!)?.querySelector<HTMLElement>("select")?.focus();
  }

  async function remove(i: number) {
    invalid.delete(path(drafts[i]));
    drafts.splice(i, 1);
    await tick();
    const at = drafts[Math.min(i, drafts.length - 1)];
    (at ? rowEl(at)?.querySelector<HTMLElement>(".remove") : builder?.querySelector<HTMLElement>(".add"))?.focus();
  }

  const rowEl = (d: Draft) => builder?.querySelector<HTMLElement>(`[data-row="${d.key}"]`);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    for (const d of drafts) {
      const f = fieldOf(d.field);
      d.error = f ? (invalid.get(path(d))?.message ?? problem(applied(d, f), f) ?? undefined) : undefined;
    }
    const over = overPicks(drafts);
    if (over >= 0) drafts[over].error ??= t("filters.tooMany", { count: MAX_PICKS });
    const wrong = drafts.find((d) => d.error);
    if (wrong) {
      await tick();
      rowEl(wrong)?.querySelector<HTMLElement>(".value :is(input, select, textarea)")?.focus();
      return;
    }
    const done = drafts.filter((d) => fieldOf(d.field)).map((d) => applied(plain(d), fieldOf(d.field)));
    open = false;
    await onapply(done);
    await tick();
    toggle?.focus();
  }

  // Drafts that `keep` refuses go, with what their editors reported.
  function prune(keep: (d: Draft) => boolean) {
    for (const d of drafts) if (!keep(d)) invalid.delete(path(d));
    drafts = drafts.filter(keep);
  }

  // A chip, Clear and Images only apply at once; an open builder's rows follow, so Apply
  // doesn't undo them.
  async function drop(i: number) {
    const gone = JSON.stringify(rows[i]);
    if (open) prune((d) => JSON.stringify(applied(plain(d), fieldOf(d.field))) !== gone);
    await onapply(rows.toSpliced(i, 1));
    await tick();
    // The chip that took its place, else the one before, else the button.
    const left = chips?.querySelectorAll<HTMLElement>(".chip") ?? [];
    (left[Math.min(i, left.length - 1)] ?? toggle)?.focus();
  }

  function imagesOnly() {
    const on = !hasImagesOnly(rows);
    if (on && blocked) return;
    if (open) {
      // A row still waiting for its value goes too: it would only stop Apply.
      const kept = setImagesOnly(drafts, on, () => ({ ...IMAGES_ONLY, key: next++ }));
      prune((d) => kept.includes(d) && (d.value !== undefined || shape(d.op) === "none"));
      if (on) drafts.push(kept.at(-1)!);
    }
    void onapply(setImagesOnly(rows, on));
  }

  async function clear() {
    if (open) prune(() => false);
    await onapply([]);
    await tick();
    toggle?.focus();
  }
</script>

<div class="filters">
  <div class="line">
    <button
      type="button"
      class="toggle"
      bind:this={toggle}
      aria-expanded={open}
      aria-controls="{id}-builder"
      onclick={show}
    >
      {t("filters.toggle")}
      {#if rows.length}<span class="badge" aria-hidden="true">{rows.length}</span>{/if}
      <Icon name="chevron" />
    </button>
    {#if images}
      <!-- aria-disabled, not disabled: it stays focusable, so its reason is read out. -->
      <button
        type="button"
        class="images"
        aria-pressed={hasImagesOnly(rows)}
        aria-disabled={blocked || undefined}
        aria-describedby={blocked ? `${id}-images-max` : undefined}
        onclick={imagesOnly}>{t("filters.imagesOnly")}</button
      >
      {#if blocked}<span id="{id}-images-max" class="vh">{t("filters.max", { count: MAX_FILTERS })}</span>{/if}
    {/if}
    {#if rows.length}
      <ul class="chips" aria-label={t("filters.applied")} bind:this={chips}>
        {#each rows as r, i (i)}
          {@const f = fieldOf(r.field)}
          {#if f}
            {@const text = describe(r, f, links)}
            <li>
              <button type="button" class="chip" aria-label={t("filters.chip", { filter: text })} onclick={() => drop(i)}>
                <span>{text}</span>
                <Icon name="close" />
              </button>
            </li>
          {/if}
        {/each}
      </ul>
      <button type="button" class="link" onclick={clear}>{t("list.clearFilters")}</button>
    {/if}
  </div>

  {#if open}
    <!-- Escape closes the builder from any control in it, as a disclosure's panel does. The
         rows are checked here, not by the browser: WebKit can call a refilled time input
         invalid and then silently refuse the submit. -->
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <form
      id="{id}-builder"
      class="builder"
      aria-label={t("filters.heading")}
      novalidate
      bind:this={builder}
      onsubmit={submit}
      onkeydown={(e) => {
        // Escape belongs to an open listbox first.
        if (e.key === "Escape" && !e.defaultPrevented && !(e.target as HTMLElement).closest('[aria-expanded="true"]')) {
          e.preventDefault();
          void close();
        }
      }}
    >
      {#each drafts as d, i (d.key)}
        {@const f = fieldOf(d.field)}
        <fieldset class="row" data-row={d.key}>
          <legend class="vh">{t("filters.row", { n: i + 1 })}</legend>
          <!-- How the rows join, for the eye; each row's legend says it to a screen reader. -->
          <span class="joint" aria-hidden="true">{i === 0 ? t("filters.where") : t("filters.andJoint")}</span>
          <span class="cell">
            <label class="vh" for="{id}-{d.key}-field">{t("filters.field")}</label>
            <select id="{id}-{d.key}-field" value={d.field} onchange={(e) => pickField(d, e.currentTarget.value)}>
              {#each fields as o (o.name)}<option value={o.name}>{fieldLabel(o)}</option>{/each}
            </select>
          </span>
          <span class="cell">
            <label class="vh" for="{id}-{d.key}-op">{t("filters.condition")}</label>
            <select id="{id}-{d.key}-op" value={d.op} onchange={(e) => pickOp(d, e.currentTarget.value as Operator)}>
              {#if f}
                {#each operatorsFor(f) as op (op)}<option value={op}>{operatorLabel(f, op)}</option>{/each}
              {/if}
            </select>
          </span>
          <span class="cell value" class:sized={f && isFileSize(f)}>
            {#if f && shape(d.op) !== "none"}
              {@const ef = editorField(f, d.op)}
              {@const Editor = editorFor(ef)}
              {#key `${d.field}/${shape(d.op)}`}
                {#if Editor}
                  <Editor
                    field={ef}
                    path={path(d)}
                    bind:value={() => toEditor(f, d.op, d.value, links), (v) => {
                      d.value = fromEditor(f, d.op, v);
                      d.error = undefined;
                    }}
                    readOnly={false}
                    errors={d.error ? [d.error] : []}
                    access={{ create: true, update: true }}
                    compact
                  />
                {/if}
              {/key}
              <!-- The editor's label says the unit to a screen reader. -->
              {#if isFileSize(f)}<span class="unit" aria-hidden="true">{t("filters.unitMB")}</span>{/if}
            {/if}
          </span>
          <button type="button" class="remove" aria-label={t("filters.remove", { n: i + 1 })} onclick={() => remove(i)}>
            <Icon name="close" />
          </button>
        </fieldset>
      {/each}
      <div class="actions">
        {#if drafts.length < MAX_FILTERS}
          <button type="button" class="add" onclick={add}><Icon name="plus" />{t("filters.add")}</button>
        {:else}
          <p class="hint">{t("filters.max", { count: MAX_FILTERS })}</p>
        {/if}
        <span class="end">
          <button type="button" onclick={close}>{t("filters.cancel")}</button>
          <button type="submit" class="primary">{t("filters.apply")}</button>
        </span>
      </div>
    </form>
  {/if}
</div>

<style>
  /* Sized by the space it's given, not the window: the builder's field panel is narrow. */
  .filters {
    margin: 0 0 1rem;
    container-type: inline-size;
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
  }
  .toggle {
    display: inline-flex;
    gap: 0.375rem;
    align-items: center;
  }
  .images[aria-disabled] {
    cursor: not-allowed;
    opacity: 0.55;
  }
  .images[aria-pressed="true"] {
    background: var(--c-text);
    border-color: var(--c-text);
    color: var(--c-surface);
  }
  .toggle[aria-expanded="true"] :global(svg) {
    transform: rotate(180deg);
  }
  .badge {
    min-width: 1.25rem;
    padding: 0 0.375rem;
    border-radius: 999px;
    background: var(--c-accent);
    color: #fff;
    font-size: 0.8125rem;
    font-weight: 600;
    line-height: 1.25rem;
    text-align: center;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .chips li {
    display: flex;
    min-width: 0;
  }
  .chip {
    display: inline-flex;
    gap: 0.375rem;
    align-items: center;
    min-width: 0;
    min-height: 2rem;
    padding: 0.25rem 0.5rem 0.25rem 0.75rem;
    border: 1px solid var(--c-accent);
    border-radius: 999px;
    background: var(--c-accent-soft);
    color: var(--c-text);
    font-size: 0.875rem;
    text-align: left;
  }
  .chip span {
    overflow-wrap: anywhere;
  }
  .chip :global(svg) {
    width: 14px;
    height: 14px;
    color: var(--c-accent);
  }
  .chip:hover {
    border-color: var(--c-text);
  }
  .link {
    min-height: 2rem;
    padding: 0 0.25rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    font-size: 0.875rem;
    text-decoration: underline;
  }
  .builder {
    margin-top: 0.75rem;
    padding: 0.75rem 1rem 1rem;
    border: 1px solid var(--c-line);
    border-left: 3px solid var(--c-accent);
    border-radius: 6px;
    background: var(--c-surface);
  }
  /* A row reads as a sentence: Where [field] [condition] [value]. */
  .row {
    display: grid;
    grid-template-columns: 3.25rem minmax(9rem, 12rem) minmax(8rem, 11rem) minmax(0, 1fr) 2.5rem;
    gap: 0.5rem;
    align-items: start;
    margin: 0;
    padding: 0.5rem 0;
    border: 0;
    border-bottom: 1px dashed var(--c-line);
    min-width: 0;
  }
  .joint {
    padding-top: 0.5rem;
    color: var(--c-muted);
    font-size: 0.875rem;
    text-align: right;
  }
  .cell {
    min-width: 0;
  }
  .sized {
    display: flex;
    gap: 0.5rem;
    align-items: start;
  }
  .sized > :global(:first-child) {
    flex: 1;
    min-width: 0;
  }
  .unit {
    padding-top: 0.5rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .row label {
    margin: 0;
  }
  .remove {
    display: inline-flex;
    justify-content: center;
    align-items: center;
    width: 2.5rem;
    padding: 0;
    border-color: transparent;
    background: none;
    color: var(--c-muted);
  }
  .remove:hover {
    border-color: var(--c-border);
    color: var(--c-danger);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
    margin-top: 0.75rem;
  }
  .add {
    display: inline-flex;
    gap: 0.375rem;
    align-items: center;
  }
  .actions .hint {
    margin: 0;
  }
  .end {
    display: flex;
    gap: 0.5rem;
    margin-left: auto;
  }
  /* Narrow: the joint and the remove button share a line, the controls stack under it. */
  @container (max-width: 36rem) {
    .row {
      grid-template-columns: minmax(0, 1fr) 2.5rem;
    }
    .joint {
      padding-top: 0.5rem;
      text-align: left;
    }
    .cell {
      grid-column: 1 / -1;
    }
    .remove {
      grid-row: 1;
      grid-column: 2;
    }
  }
</style>
