<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick, untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import { choicesOf, derivedFrom, storedOptions, valueFrom } from "../choices.ts";

  // A select's or radio's choices (D8): a row each, Label and Stored value, the value derived
  // from the label until it's edited. A value the stored field has, or one typed by hand, counts
  // as edited, so relabelling never moves what documents hold. Rows with nothing typed aren't
  // stored.
  let {
    options,
    stored,
    onchange,
    errorId,
  }: {
    options: unknown;
    /** The stored field's options, when it has a stored counterpart. */
    stored?: unknown;
    onchange: (next: (string | { label: string; value: string })[]) => void;
    /** The id of an error shown for the choices, which every input is described by. */
    errorId?: string;
  } = $props();
  const uid = $props.id();

  type Row = { key: number; label: string; value: string; edited: boolean };
  let next = 0;
  const load = (o: unknown): Row[] => {
    const kept = new Set(choicesOf(stored).map((c) => c.value));
    return choicesOf(o).map((c) => ({ key: next++, ...c, edited: kept.has(c.value) || !derivedFrom(c.label, c.value) }));
  };
  const blank = (): Row => ({ key: next++, label: "", value: "", edited: false });
  // None yet (Add field's), one empty row to type in.
  let rows = $state<Row[]>(untrack(() => (Array.isArray(options) && options.length ? load(options) : [blank()])));
  const kept = (r: Row) => r.label.trim() !== "" || r.value !== "";
  const out = () => storedOptions(rows.filter(kept).map((r) => ({ label: r.label.trim() || r.value, value: r.value })));
  let sent = canonicalJson(untrack(out));
  // Options changed elsewhere (an undo, a type change) replace the rows.
  $effect(() => {
    const now = canonicalJson(options ?? []);
    untrack(() => {
      if (now !== sent && now !== canonicalJson(out())) {
        rows = load(options);
        sent = now;
      }
    });
  });

  function emit() {
    const o = out();
    sent = canonicalJson(o);
    onchange(o);
  }
  /** A label typed: its value follows, past the other rows' values, until the value's edited. */
  function relabel(r: Row, label: string) {
    r.label = label;
    if (!r.edited) r.value = label.trim() ? valueFrom(label, rows.filter((x) => x !== r).map((x) => x.value)) : "";
    emit();
  }

  const nameOf = (r: Row, i: number) => r.label.trim() || t("rows.row", { n: i + 1 });
  const focus = async (sel: string) => {
    await tick();
    document.querySelector<HTMLElement>(sel)?.focus();
  };
  function move(i: number, by: number) {
    const [r] = rows.splice(i, 1);
    rows.splice(i + by, 0, r);
    emit();
    // Focus follows the row; at an end, where its button turns off, to the other one.
    const end = by < 0 ? i + by === 0 : i + by === rows.length - 1;
    void focus(`#${uid}-${r.key}-${(by < 0) !== end ? "up" : "down"}`);
  }
  function remove(i: number) {
    rows.splice(i, 1);
    emit();
    const near = rows[Math.min(i, rows.length - 1)];
    void focus(near ? `#${uid}-${near.key}-label` : `#${uid}-add`);
  }
  function add() {
    rows.push(blank());
    void focus(`#${uid}-${rows.at(-1)!.key}-label`);
  }
</script>

<fieldset class="choices">
  <legend>{t("builder.add.choices")}</legend>
  <div class="head" aria-hidden="true">
    <span>{t("builder.add.label")}</span><span>{t("builder.settings.storedValue")}</span>
  </div>
  <ol>
    {#each rows as r, i (r.key)}
      <li>
        <span class="cell">
          <span class="cap" aria-hidden="true">{t("builder.add.label")}</span>
          <input
            id="{uid}-{r.key}-label"
            type="text"
            aria-label={`${t("builder.add.label")} ${t("rows.row", { n: i + 1 })}`}
            aria-invalid={errorId ? "true" : undefined}
            aria-describedby={errorId}
            value={r.label}
            oninput={(e) => relabel(r, e.currentTarget.value)}
          />
        </span>
        <span class="cell">
          <span class="cap" aria-hidden="true">{t("builder.settings.storedValue")}</span>
          <input
            type="text"
            class="mono"
            aria-label={`${t("builder.settings.storedValue")} ${t("rows.row", { n: i + 1 })}`}
            spellcheck="false"
            autocomplete="off"
            value={r.value}
            oninput={(e) => {
              r.value = e.currentTarget.value;
              r.edited = true;
              emit();
            }}
          />
        </span>
        <span class="acts">
          <button type="button" class="icon" id="{uid}-{r.key}-up" disabled={i === 0} aria-label={t("rows.moveUp", { row: nameOf(r, i) })} onclick={() => move(i, -1)}>
            <Icon name="up" />
          </button>
          <button
            type="button"
            class="icon"
            id="{uid}-{r.key}-down"
            disabled={i === rows.length - 1}
            aria-label={t("rows.moveDown", { row: nameOf(r, i) })}
            onclick={() => move(i, 1)}
          >
            <Icon name="down" />
          </button>
          <button type="button" class="icon" aria-label={t("rows.remove", { row: nameOf(r, i) })} onclick={() => remove(i)}>
            <Icon name="close" />
          </button>
        </span>
      </li>
    {/each}
  </ol>
  <button type="button" class="add" id="{uid}-add" onclick={add}><Icon name="plus" />{t("rows.addRow")}</button>
</fieldset>

<style>
  .choices {
    min-width: 0;
    max-width: 40rem;
    margin: 0;
    padding: 0;
    border: 0;
  }
  legend {
    padding: 0;
    margin-bottom: 0.375rem;
    font-weight: 600;
  }
  /* Label and Stored value side by side, the row's buttons after them. */
  .head,
  li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) auto;
    gap: 0.375rem;
    align-items: center;
  }
  .head {
    color: var(--c-muted);
    font-size: 0.8125rem;
  }
  .head span:last-child {
    grid-column: 2 / span 2;
  }
  ol {
    display: grid;
    gap: 0.375rem;
    margin: 0.25rem 0 0.5rem;
    padding: 0;
    list-style: none;
  }
  .cell {
    display: grid;
    min-width: 0;
  }
  input {
    min-width: 0;
  }
  /* A row's own column names, for when the heading row is gone. */
  .cap {
    display: none;
    color: var(--c-muted);
    font-size: 0.8125rem;
  }
  .mono {
    font-family: var(--font-mono, monospace);
    font-size: 0.875rem;
  }
  .acts {
    display: flex;
    gap: 0.125rem;
  }
  /* Shared with the Settings tab's lists. */
  :global(button.icon) {
    display: inline-flex;
    justify-content: center;
    align-items: center;
    width: 2rem;
    height: 2rem;
    padding: 0;
    border-color: transparent;
    background: none;
    color: var(--c-muted);
  }
  :global(button.icon:hover:not(:disabled)) {
    border-color: var(--c-border);
    color: var(--c-text);
  }
  :global(button.icon:disabled) {
    opacity: 0.35;
  }
  .add {
    display: inline-flex;
    gap: 0.375rem;
    align-items: center;
  }
  /* Narrow: the value goes under its label, the buttons beside both. */
  @media (width < 600px) {
    .head {
      display: none;
    }
    li {
      grid-template-columns: minmax(0, 1fr) auto;
      padding-bottom: 0.375rem;
      border-bottom: 1px dashed var(--c-line);
    }
    .acts {
      grid-column: 2;
      grid-row: 1 / span 2;
      align-self: center;
    }
    .cap {
      display: block;
    }
  }
</style>
