<script lang="ts">
  import "./text.ts";
  import { tick } from "svelte";
  import { on } from "svelte/events";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import { builder } from "./context.ts";
  import type { Draft } from "./draft.svelte.ts";
  import FieldList from "./FieldList.svelte";
  import MoveTo from "./MoveTo.svelte";
  import { containerOf, moveField, nameOf, namesAtLevel, stepDown, stepUp, targets, type Target } from "./moves.ts";
  import { bindRefs, namedPath, readersOf } from "./refs.ts";
  import { reservedAt, typeName } from "./types.ts";

  type Obj = Record<string, unknown>;

  // One field in the list (D5): its button opens its settings in place, Move up and Move down
  // move it, More holds the rest; containers list their fields beneath it.
  let {
    draft,
    list,
    field,
    index,
    depth,
    selected,
    onselect,
  }: { draft: Draft; list: Field[]; field: Field; index: number; depth: number; selected: Field | null; onselect: (f: Field | null) => void } =
    $props();
  const b = builder();
  const uid = $props.id();
  const key = $derived(b.keyOf(field));

  const open = $derived(selected === field);
  const label = $derived(nameOf(field));
  const type = $derived(typeName(field));
  const required = $derived(field.required === true);
  const up = $derived(stepUp(draft.schema, list, index));
  const down = $derived(stepDown(draft.schema, list, index));
  const errors = $derived(b.errorsOf(field));
  const renamed = $derived(b.renamedFrom(field));
  const uses = $derived(b.usesStored(field));
  const hasLabel = $derived(field.type !== "row" && field.type !== "tabs");
  const named = $derived(!["row", "collapsible", "tabs"].includes(field.type));

  /** Moves the field to `to`, says where it landed, and keeps focus on `act` (D6). */
  function go(to: Target, act?: "up" | "down") {
    moveField(draft, { list, index: list.indexOf(field) }, to);
    const where = to.list;
    const position = where.indexOf(field) + 1;
    b.say(t("builder.moved", { label, position, count: where.length, where: containerOf(draft.schema, where) || b.name }));
    b.focus(field, act ?? "toggle", act === "up" ? "down" : act === "down" ? "up" : undefined);
  }

  // One menu open at a time, closed by a click outside too (Builder's window handler).
  const menu = $derived(b.menu === field);
  const setMenu = (v: boolean) => (b.menu = v ? field : b.menu === field ? null : b.menu);
  let moving = $state(false);
  let menuEl = $state<HTMLElement>();
  // Escape closes the menu and goes back to its button.
  $effect(() =>
    menuEl
      ? on(menuEl, "keydown", (e) => {
          if (e.key !== "Escape" || !menu) return;
          setMenu(false);
          menuEl?.querySelector<HTMLElement>("[data-act=more]")?.focus();
        })
      : undefined,
  );

  function remove() {
    setMenu(false);
    if (open) onselect(null);
    const i = list.indexOf(field);
    draft.remove(list, i);
    b.say(t("builder.removedSay", { label }));
    // To the row that took its place, else to this one's Undo (D17).
    b.focus(list[i] ?? field, "toggle");
  }

  /** `name`, or with a number after it when that's taken. */
  const free = (name: string, taken: string[]) => {
    if (!taken.includes(name)) return name;
    for (let n = 2; ; n++) {
      const next = `${name.slice(0, 64 - String(n).length)}${n}`;
      if (!taken.includes(next)) return next;
    }
  };
  /** Gives the fields a copy brings to this level names no other field here has. */
  function unclash(fields: Obj[], taken: string[]) {
    for (const f of fields) {
      if (f.type === "row" || f.type === "collapsible") unclash((f.fields ?? []) as Obj[], taken);
      else if (f.type === "tabs")
        for (const tab of (f.tabs ?? []) as Obj[]) {
          if (typeof tab.name === "string") taken.push((tab.name = free(tab.name, taken)));
          else unclash((tab.fields ?? []) as Obj[], taken);
        }
      else if (typeof f.name === "string") taken.push((f.name = free(f.name, taken)));
    }
  }
  function duplicate() {
    setMenu(false);
    const copy = draft.duplicate(field);
    unclash([copy], [...namesAtLevel(draft.schema, list), ...reservedAt(draft.schema, list)]);
    const i = list.indexOf(field) + 1;
    list.splice(i, 0, copy);
    b.say(t("rows.duplicated", { row: label, n: i + 1 }));
    b.focus(list[i], "toggle");
  }

  // Name [Change] (D13): a saved field's stored name, which code reading the API knows it by.
  let changing = $state(false);
  const stored = $derived.by(() => {
    const id = draft.identityOf(field);
    return id && b.isKept(field) ? id.originPath : undefined;
  });
  let nameInput = $state<HTMLInputElement>();
  async function change() {
    changing = true;
    await tick();
    nameInput?.focus();
  }
  const warning = $derived(t("builder.rename.keeps", { name: "\u0000" }).split("\u0000"));
  // Others name it as conditions do: no block slugs, as stored before this draft.
  const readers = $derived.by(() => {
    if (!changing || !stored) return [];
    const path = draft.baseline ? namedPath(draft.baseline, stored) : undefined;
    return path ? readersOf(b.world, draft.schema, path) : [];
  });
  function rename(e: Event & { currentTarget: HTMLInputElement }) {
    // Each reference is bound to the field it names first, then follows that field's new path.
    const rewrite = bindRefs(draft.schema, draft.refMemory);
    draft.set(field, "name", e.currentTarget.value.trim());
    rewrite();
  }

  // Dragging by the handle, within this data level only (R2): the buttons do the rest.
  function grab(e: PointerEvent) {
    if (e.button !== 0) return;
    e.preventDefault();
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    b.drag = { field };
  }
  function pull(e: PointerEvent) {
    if (b.drag?.field !== field) return;
    const li = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>("li[data-row]");
    const over = li ? b.fieldOf(Number(li.dataset.row)) : undefined;
    const head = li?.querySelector(":scope > .toggle")?.getBoundingClientRect();
    if (!over || !head || over === field) return void (b.drag = { field });
    const after = e.clientY > head.top + head.height / 2;
    // Only a place at this level is a target; one inside a group or a list row isn't.
    const to = targets(draft.schema, field).same.find((x) => x.list.includes(over) && x.index === x.list.indexOf(over) + (after ? 1 : 0));
    b.drag = { field, over, after, to };
  }
  function drop() {
    const to = b.drag?.field === field ? b.drag.to : undefined;
    b.drag = null;
    if (to) go(to);
  }
  const line = $derived(b.drag?.to && b.drag.over === field ? (b.drag.after ? "after" : "before") : undefined);
  const blocks = $derived((Array.isArray(field.blocks) ? field.blocks : []) as Obj[]);
</script>

<li class="row" class:bad={errors.length > 0} class:open class:dragging={b.drag?.field === field} data-row={key} data-line={line} id="row-{key}">
  <span class="handle" aria-hidden="true" onpointerdown={grab} onpointermove={pull} onpointerup={drop} onpointercancel={() => (b.drag = null)}
    ><Icon name="grip" /></span
  >
  <button
    type="button"
    class="toggle"
    data-act="toggle"
    aria-expanded={open}
    aria-controls="{uid}-body"
    aria-label={required
      ? t("builder.row.nameRequired", { label, type, position: index + 1, count: list.length })
      : t("builder.row.name", { label, type, position: index + 1, count: list.length })}
    aria-describedby={errors.length ? `${uid}-errors` : undefined}
    onclick={() => onselect(open ? null : field)}
  >
    <span class="chevron" class:shut={!open} aria-hidden="true"><Icon name="chevron" /></span>
    <span class="label">{label}</span>
  </button>
  <!-- Straight after the row's button, so its first control is one Tab away (D17); the grid
       draws it under the row. -->
  <div class="body" id="{uid}-body" hidden={!open}>
    {#if open}
      {#if hasLabel}
        <label class="line">
          <span>{field.type === "collapsible" ? t("builder.add.sectionTitle") : t("builder.add.label")}</span>
          <input type="text" data-act="label" value={field.label ?? ""} oninput={(e) => draft.set(field, "label", e.currentTarget.value || undefined)} />
        </label>
      {/if}
      {#if named}
        {#if changing}
          <label class="line">
            <span>{t("builder.add.name")}</span>
            <input
              type="text"
              class="mono"
              bind:this={nameInput}
              value={field.name ?? ""}
              aria-describedby={stored ? `${uid}-keeps` : undefined}
              onchange={rename}
            />
          </label>
          {#if stored}
            <p class="hint" id="{uid}-keeps">{warning[0]}<code>{stored.split(".").at(-1)}</code>{warning[1]}</p>
            {#each readers as r, i (i)}<p class="hint warn">{r}</p>{/each}
          {/if}
        {:else}
          <p class="name">
            {t("builder.add.nameIs")} <code>{field.name}</code>
            <button type="button" class="link" onclick={change}>{t("builder.add.change")}</button>
          </p>
        {/if}
      {/if}
    {/if}
  </div>
  <span class="meta" aria-hidden="true">
    {#if named && field.name}<code>{field.name}</code>{/if}
    <!-- A row or tabs field goes by its type, so it isn't said twice. -->
    {#if type !== label}<span class="type">{type}</span>{/if}
    {#if required}<span class="req">{t("builder.row.required")}</span>{/if}
  </span>
  {#if renamed || uses || errors.length}
    <div class="notes">
      {#if renamed}<p>{t("builder.renamedFrom", { name: renamed })}</p>{/if}
      {#if uses}<p>{t("builder.usesStored", { name: uses })}</p>{/if}
      {#if errors.length}
        <div id="{uid}-errors">
          {#each errors as message, i (i)}<p class="error">{t("builder.fixThis", { message })}</p>{/each}
        </div>
      {/if}
    </div>
  {/if}
  <div class="acts">
    <button type="button" data-act="up" aria-label={t("rows.moveUp", { row: label })} disabled={!up} onclick={() => up && go(up, "up")}><Icon name="up" /></button>
    <button type="button" data-act="down" aria-label={t("rows.moveDown", { row: label })} disabled={!down} onclick={() => down && go(down, "down")}
      ><Icon name="down" /></button
    >
    <div class="more" bind:this={menuEl} onfocusout={(e) => menu && e.relatedTarget instanceof Node && !menuEl?.contains(e.relatedTarget) && setMenu(false)}>
      <button
        type="button"
        data-act="more"
        aria-label={t("builder.more", { label })}
        aria-expanded={menu}
        aria-controls="{uid}-menu"
        onclick={() => setMenu(!menu)}><span aria-hidden="true">⋯</span></button
      >
      <ul id="{uid}-menu" hidden={!menu}>
        <li>
          <button
            type="button"
            onclick={() => {
              setMenu(false);
              onselect(field);
              b.focus(field, "toggle");
            }}>{t("list.edit")}</button
          >
        </li>
        <li><button type="button" onclick={duplicate}>{t("builder.duplicate")}</button></li>
        <li>
          <button
            type="button"
            onclick={() => {
              setMenu(false);
              moving = true;
            }}>{t("builder.moveTo")}</button
          >
        </li>
        <li><button type="button" class="danger" onclick={remove}>{t("builder.delete")}</button></li>
      </ul>
    </div>
  </div>
  <div class="kids">
  {#if field.type === "tabs"}
    {#each field.tabs ?? [] as tab, ti (ti)}
      {#if Array.isArray(tab.fields)}
        {@const name = tab.label ?? tab.name ?? type}
        <div class="sub">
          <p class="subhead">{name}</p>
          <FieldList {draft} list={tab.fields} label={name} depth={depth + 1} {selected} {onselect} />
        </div>
      {/if}
    {/each}
  {:else if field.type === "blocks"}
    {#each blocks as block, bi (bi)}
      {@const labels = (block.labels ?? {}) as Obj}
      {@const name = String(labels.singular ?? block.slug ?? block.blockRef)}
      <div class="sub">
        <p class="subhead">{name}</p>
        {#if Array.isArray(block.fields)}
          <FieldList {draft} list={block.fields as Field[]} label={name} depth={depth + 1} {selected} {onselect} />
        {/if}
      </div>
    {/each}
  {:else if Array.isArray(field.fields)}
    <FieldList {draft} list={field.fields} {label} depth={depth + 1} {selected} {onselect} />
  {/if}
  </div>
</li>
{#if moving}
  <MoveTo
    {draft}
    {field}
    {label}
    onpick={(to) => {
      moving = false;
      go(to);
    }}
    onclose={() => {
      moving = false;
      b.focus(field, "more");
    }}
  />
{/if}

<style>
  /* The DOM puts the settings right after the row's button (D17); the grid lays them out
     under the row, with the actions on its right. */
  .row {
    position: relative;
    display: grid;
    grid-template-columns: 1.5rem minmax(0, max-content) minmax(0, 1fr) auto;
    grid-template-areas:
      "handle toggle meta acts"
      "notes notes notes notes"
      "body body body body"
      "kids kids kids kids";
    column-gap: 0.5rem;
    align-items: center;
    padding: 0 0.25rem;
    scroll-margin-top: 5rem;
  }
  .handle {
    grid-area: handle;
  }
  .toggle {
    grid-area: toggle;
  }
  .meta {
    grid-area: meta;
  }
  .acts {
    grid-area: acts;
  }
  .notes {
    grid-area: notes;
  }
  .body {
    grid-area: body;
  }
  .kids {
    grid-area: kids;
    min-width: 0;
  }
  .row:not(:first-child) {
    border-top: 1px solid var(--c-line);
  }
  .row.dragging {
    opacity: 0.55;
  }
  .row[data-line]::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    height: 3px;
    border-radius: 2px;
    background: var(--c-accent);
  }
  .row[data-line="before"]::after {
    top: -2px;
  }
  .row[data-line="after"]::after {
    bottom: -2px;
  }
  .row.bad > .handle {
    box-shadow: inset 3px 0 0 var(--c-danger);
  }
  .handle {
    display: grid;
    place-items: center;
    width: 1.5rem;
    min-height: 2.25rem;
    color: var(--c-muted);
    cursor: grab;
    touch-action: none;
  }
  .toggle {
    display: flex;
    gap: 0.375rem;
    align-items: center;
    min-width: 0;
    min-height: 2.25rem;
    padding: 0.25rem;
    border: 0;
    background: none;
    font-weight: 600;
    text-align: left;
  }
  /* A word too long for a narrow row is hyphenated rather than cut anywhere. */
  .label {
    overflow-wrap: break-word;
    hyphens: auto;
    min-width: 0;
  }
  .chevron {
    display: grid;
    transition: transform 0.12s;
  }
  .chevron.shut {
    transform: rotate(-90deg);
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    gap: 0 0.75rem;
    align-items: baseline;
    min-width: 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  code {
    font-family: var(--font-mono, monospace);
    font-size: 0.8125rem;
    overflow-wrap: anywhere;
  }
  .req {
    color: var(--c-text);
  }
  .acts {
    display: flex;
  }
  .acts button {
    display: grid;
    place-items: center;
    width: 2rem;
    min-height: 2rem;
    padding: 0;
    border: 0;
    border-radius: 4px;
    background: none;
    color: var(--c-muted);
  }
  .acts button:hover:not(:disabled) {
    background: var(--c-bg);
    color: var(--c-text);
  }
  .acts button:disabled {
    cursor: not-allowed;
    opacity: 0.4;
  }
  .more {
    position: relative;
  }
  .more ul {
    position: absolute;
    right: 0;
    z-index: 5;
    min-width: 10rem;
    margin: 0.25rem 0 0;
    padding: 0.25rem;
    list-style: none;
    border: 1px solid var(--c-line);
    border-radius: 6px;
    background: var(--c-surface);
    box-shadow: 0 6px 18px rgb(17 19 21 / 0.12);
  }
  .more ul button {
    display: block;
    width: 100%;
    min-height: 2rem;
    padding: 0.25rem 0.75rem;
    text-align: left;
    color: var(--c-text);
  }
  .more ul button.danger {
    color: var(--c-danger);
  }
  .notes {
    padding: 0 0.5rem 0.5rem 2.25rem;
    font-size: 0.875rem;
  }
  .notes p {
    margin: 0;
    color: var(--c-muted);
  }
  .notes p.error {
    color: var(--c-danger);
  }
  .body:not([hidden]) {
    display: grid;
    margin: 0 -0.25rem;
    gap: 0.75rem;
    padding: 0.75rem 0.75rem 1rem 2.25rem;
    background: var(--c-bg);
  }
  .line {
    display: grid;
    gap: 0.25rem;
    max-width: 32rem;
  }
  .line span {
    font-weight: 600;
  }
  .mono {
    font-family: var(--font-mono, monospace);
  }
  .name,
  .hint {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .hint {
    max-width: 40rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .hint.warn {
    color: var(--c-text);
  }
  .link {
    min-height: 1.5rem;
    padding: 0 0.25rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  .sub {
    margin-left: 2rem;
  }
  .subhead {
    margin: 0.5rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  @media (width < 600px) {
    /* The name and type take a line of their own under the label, so nothing gets squeezed. */
    .row {
      grid-template-columns: 1.5rem minmax(0, 1fr) auto;
      grid-template-areas:
        "handle toggle acts"
        ". meta meta"
        "notes notes notes"
        "body body body"
        "kids kids kids";
    }
    .meta {
      padding-bottom: 0.375rem;
    }
    /* Still 28px targets, above 2.5.8's 24px. */
    .acts button {
      width: 1.75rem;
    }
    .notes,
    .body {
      padding-left: 0.75rem;
    }
    .sub {
      margin-left: 0.75rem;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .chevron {
      transition: none;
    }
  }
</style>
