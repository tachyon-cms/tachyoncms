<script lang="ts">
  import { type Snippet, tick, untrack } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { nameAt } from "#lib/form/conditions.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field as FieldDef } from "#lib/session.svelte.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import Field from "./Field.svelte";
  import { formContext, listsHere } from "./props.ts";
  import RowFields from "./RowFields.svelte";

  type Obj = Record<string, unknown>;

  // The rows of an array or blocks field as cards (D14b): each collapses, moves up and down,
  // is duplicated or removed, and can be dragged by its handle; the keyboard uses the buttons.
  let {
    field,
    path,
    value = $bindable(),
    readOnly,
    errors,
    fieldsOf,
    titleOf,
    nameOf,
    copy,
    add,
  }: {
    field: FieldDef;
    path: string;
    value: unknown;
    readOnly: boolean;
    errors: string[];
    /** The fields a row shows; none for a row the schema can't place. */
    fieldsOf: (row: unknown) => FieldDef[] | undefined;
    /** What a card's header says. */
    titleOf: (row: unknown, i: number) => string;
    /** What the row's buttons name it by, for a screen reader. */
    nameOf: (row: unknown, i: number) => string;
    /** A row to add after `row`, as Duplicate makes it. */
    copy: (row: unknown) => unknown;
    /** What adds a row: given `insert`, whether the list is full, and the id of the line saying so. */
    add: Snippet<[(row: Obj) => void, boolean, string]>;
  } = $props();
  const id = $props.id();
  const context = formContext();
  const lists = listsHere();
  // The list's path as conditions name it, which each row's own list entry needs.
  const name = $derived(nameAt(path, lists()));
  const rows = $derived<unknown[]>(Array.isArray(value) ? value : []);
  const [min, max] = $derived([field.minRows as number | undefined, field.maxRows as number | undefined]);
  const full = $derived(max != null && rows.length >= max);
  const atMin = $derived(min != null && rows.length <= min);

  // Each row's key, kept beside the rows rather than on them: a save hands back new objects
  // (and array rows have no id), so neither identity nor id would survive it. Every change
  // made here moves the keys with the rows; a change from outside keeps them by position.
  const keys: number[] = [];
  let next = 0;
  const keyed = $derived.by(() => {
    // Rows gone from outside take their keys with them, so a row added later gets a new one,
    // not a removed row's closed state.
    keys.length = Math.min(keys.length, rows.length);
    return rows.map((_, i) => (keys[i] ??= next++));
  });
  const closed = new SvelteSet<number>();
  let said = $state("");
  let root = $state<HTMLElement>();

  // The form asks a row to open, to show an error or focus a field inside.
  // Only when it asks: a move changes which row sits at a place asked for before.
  $effect.pre(() => {
    const asked = [...(context.open ?? [])];
    untrack(() => keyed).forEach((k, i) => {
      if (asked.includes(`${path}.${i}`)) closed.delete(k);
    });
  });

  const rowHasErrors = (i: number) => {
    const at = `${path}.${i}`;
    return (context.errorPaths?.() ?? []).some((p) => p === at || p.startsWith(`${at}.`));
  };

  /** Says `text` in the live region, read again even when it's what was said last. */
  async function say(text: string) {
    said = "";
    await tick();
    said = text;
  }

  /** Focuses the control `act` on the row keyed `key`, or, when that's disabled, `or`. */
  async function focus(key: number, act: string, or?: string) {
    await tick();
    const card = root?.querySelector(`[data-key="${key}"]`);
    const pick = (a?: string) => (a ? card?.querySelector<HTMLElement>(`[data-act="${a}"]:not(:disabled)`) : null);
    (pick(act) ?? pick(or) ?? card?.querySelector<HTMLElement>('[data-act="toggle"]'))?.focus();
  }

  /** Writes `list` with `order` as its keys: a row's place in `order` is its new index. */
  function write(list: unknown[], order: number[]) {
    keys.splice(0, keys.length, ...order);
    value = list;
  }

  const snapshot = () => $state.snapshot(rows) as unknown[];

  function move(from: number, to: number, act?: "up" | "down") {
    if (to < 0 || to >= rows.length || to === from) return;
    const [list, order] = [snapshot(), [...keyed]];
    list.splice(to, 0, ...list.splice(from, 1));
    order.splice(to, 0, ...order.splice(from, 1));
    const key = order[to];
    write(list, order);
    void say(t("rows.moved", { row: nameOf(list[to], from), position: to + 1, count: list.length }));
    // At the top or bottom its button is disabled, so focus goes to the other one.
    if (act) void focus(key, act, act === "up" ? "down" : "up");
  }

  function duplicate(i: number) {
    if (full) return;
    const [list, order] = [snapshot(), [...keyed]];
    list.splice(i + 1, 0, copy(list[i]));
    const key = next++;
    order.splice(i + 1, 0, key);
    write(list, order);
    void say(t("rows.duplicated", { row: nameOf(list[i], i), n: i + 2 }));
    void focus(key, "toggle");
  }

  function remove(i: number) {
    if (atMin) return;
    const [list, order] = [snapshot(), [...keyed]];
    const [gone] = list.splice(i, 1);
    order.splice(i, 1);
    write(list, order);
    void say(t("rows.removed", { row: nameOf(gone, i) }));
    // To the row that took its place, else the one before, else whatever adds a row.
    const after = order[Math.min(i, order.length - 1)];
    if (after != null) void focus(after, "toggle");
    else void tick().then(() => root?.querySelector<HTMLElement>(".add button:not(:disabled)")?.focus());
  }

  async function insert(row: Obj) {
    if (full) return;
    const key = next++;
    const list = [...snapshot(), row];
    write(list, [...keyed, key]);
    void say(t("rows.added", { row: nameOf(row, list.length - 1) }));
    await tick();
    const card = root?.querySelector(`[data-key="${key}"]`);
    (card?.querySelector<HTMLElement>(".body :is(input, select, textarea, button)") ?? card?.querySelector<HTMLElement>('[data-act="toggle"]'))?.focus();
  }

  // Dragging by the handle: `to` is where the row would land, as the buttons count.
  let drag = $state<{ from: number; to: number } | null>(null);
  function grab(e: PointerEvent, i: number) {
    if (e.button !== 0 || readOnly) return;
    e.preventDefault();
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    drag = { from: i, to: i };
  }
  function pull(e: PointerEvent) {
    if (!drag || !root) return;
    const { from } = drag;
    const cards = [...root.querySelectorAll<HTMLElement>(":scope > ol > li")];
    // The rows other than the one dragged whose middle is above the pointer go before it.
    drag.to = cards.filter((c, j) => {
      const r = c.getBoundingClientRect();
      return j !== from && r.top + r.height / 2 < e.clientY;
    }).length;
  }
  function drop() {
    if (!drag) return;
    const { from, to } = drag;
    drag = null;
    move(from, to);
  }
  // Where the drop line shows: before the row it lands on when moving up, after it moving down.
  const line = (i: number) => (!drag || drag.to === drag.from || i !== drag.to ? null : drag.to < drag.from ? "before" : "after");
</script>

<Field {field} {errors} {readOnly} layout="fieldset">
  <div class="rows" bind:this={root}>
    {#if rows.length > 3}
      <div class="all">
        <button type="button" class="link" onclick={() => closed.clear()}>{t("rows.expandAll")}</button>
        <button type="button" class="link" onclick={() => keyed.forEach((k) => closed.add(k))}>{t("rows.collapseAll")}</button>
      </div>
    {/if}
    {#if rows.length}
      <ol>
        {#each rows as row, i (keyed[i])}
          {@const key = keyed[i]}
          {@const open = !closed.has(key)}
          {@const bad = rowHasErrors(i)}
          {@const title = titleOf(row, i)}
          {@const label = nameOf(row, i)}
          {@const fields = fieldsOf(row)}
          <li class="card" class:bad class:dragging={drag?.from === i} data-key={key} data-line={line(i)} data-path="{path}.{i}">
            <div class="head">
              {#if !readOnly}
                <span class="handle" aria-hidden="true" onpointerdown={(e) => grab(e, i)} onpointermove={pull} onpointerup={drop} onpointercancel={() => (drag = null)}
                  ><Icon name="grip" /></span
                >
              {/if}
              <button
                type="button"
                class="toggle"
                data-act="toggle"
                aria-expanded={open}
                aria-controls="{id}-{key}"
                onclick={() => (open ? closed.add(key) : closed.delete(key))}
              >
                <span class="chevron" class:shut={!open} aria-hidden="true"><Icon name="chevron" /></span>
                <span class="title">{title}</span>
                {#if bad}<span class="mark">{t("fields.hasErrors")}</span>{/if}
              </button>
              {#if !readOnly}
                <div class="acts">
                  <button type="button" data-act="up" aria-label={t("rows.moveUp", { row: label })} disabled={i === 0} onclick={() => move(i, i - 1, "up")}
                    ><Icon name="up" /></button
                  >
                  <button
                    type="button"
                    data-act="down"
                    aria-label={t("rows.moveDown", { row: label })}
                    disabled={i === rows.length - 1}
                    onclick={() => move(i, i + 1, "down")}><Icon name="down" /></button
                  >
                  <button type="button" data-act="duplicate" aria-label={t("rows.duplicate", { row: label })} disabled={full} onclick={() => duplicate(i)}
                    ><Icon name="copy" /></button
                  >
                  <button type="button" data-act="remove" aria-label={t("rows.remove", { row: label })}
                    aria-describedby={atMin ? `${id}-min` : undefined}
                    disabled={atMin}
                    onclick={() => remove(i)}
                    ><Icon name="close" /></button
                  >
                </div>
              {/if}
            </div>
            <!-- Hidden, not removed: an editor holding something it couldn't read must stay to say so. -->
            <div class="body" id="{id}-{key}" hidden={!open}>
              {#if fields && typeof row === "object" && row !== null}
                <RowFields {fields} value={row} path="{path}.{i}" {name} {readOnly} />
              {:else}
                <p class="hint">{t("rows.unknown")}</p>
              {/if}
            </div>
          </li>
        {/each}
      </ol>
    {/if}
    {#if !readOnly}
      <div class="add">
        {@render add(insert, full, `${id}-full`)}
        {#if full}<span id="{id}-full" class="hint">{t("rows.atMost", { count: max ?? 0 })}</span>{/if}
        {#if atMin && rows.length}<span id="{id}-min" class="hint">{t("rows.atLeast", { count: min ?? 0 })}</span>{/if}
      </div>
    {/if}
    <p class="vh" role="status">{said}</p>
  </div>
</Field>

<style>
  .rows {
    margin-top: 0.375rem;
  }
  ol {
    display: grid;
    gap: 0.5rem;
    margin: 0 0 0.75rem;
    padding: 0;
    list-style: none;
  }
  .card {
    position: relative;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  /* A row holding an error says so in its name too; the bar is for the eye. */
  .card.bad {
    border-color: var(--c-danger);
    box-shadow: inset 3px 0 0 var(--c-danger);
  }
  .card.dragging {
    opacity: 0.55;
  }
  .card[data-line]::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    height: 3px;
    border-radius: 2px;
    background: var(--c-accent);
  }
  .card[data-line="before"]::after {
    top: -0.375rem;
  }
  .card[data-line="after"]::after {
    bottom: -0.375rem;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 0.25rem;
    min-height: 2.75rem;
    padding: 0 0.375rem 0 0.25rem;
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
  .handle :global(svg) {
    stroke-width: 3;
  }
  .toggle {
    display: flex;
    flex: 1;
    gap: 0.5rem;
    align-items: center;
    min-width: 0;
    padding: 0.5rem 0.375rem;
    border: 0;
    background: none;
    font-weight: 600;
    text-align: left;
  }
  .title {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chevron {
    display: grid;
    transition: transform 0.12s;
  }
  .chevron.shut {
    transform: rotate(-90deg);
  }
  .mark {
    flex: none;
    font-weight: 400;
    color: var(--c-danger);
  }
  .acts {
    display: flex;
    flex: none;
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
  .acts button[data-act="remove"]:hover:not(:disabled) {
    color: var(--c-danger);
  }
  button:disabled {
    cursor: not-allowed;
    opacity: 0.4;
  }
  .body {
    padding: 0.75rem 1rem 0;
    border-top: 1px solid var(--c-line);
  }
  .body .hint {
    margin: 0 0 0.75rem;
  }
  .all {
    display: flex;
    justify-content: flex-end;
    gap: 1rem;
    margin-bottom: 0.375rem;
  }
  .link {
    min-height: 1.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  .add {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
  }
  .add .hint {
    margin: 0;
  }
  @media (width < 600px) {
    .body {
      padding: 0.75rem 0.75rem 0;
    }
  }
</style>
