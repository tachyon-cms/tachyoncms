<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { builder } from "../context.ts";
  import { dataPaths, type Draft } from "../draft.svelte.ts";
  import { containerOf, nameOf, namesAtLevel } from "../moves.ts";
  import { bindRefs } from "../refs.ts";
  import { apiName, reservedAt, tabTitle } from "../types.ts";
  import { holdsKept } from "./write.ts";

  type Tab = NonNullable<Field["tabs"]>[number];

  // A tabs field's tabs (D8): each with its Label (required), "Store fields under a name" and
  // [Remove]; [+ Add tab]; at least one tab. Naming a tab, or unnaming one, moves its fields
  // across data levels (D6), so it says what starts empty before it's applied.
  let { draft, field, list }: { draft: Draft; field: Field; list: Field[] } = $props();
  const b = builder();
  const uid = $props.id();
  const tabs = $derived(field.tabs ?? []);
  const titleOf = tabTitle;
  // The tab whose name is about to be given or taken, while its warning shows.
  let pending = $state<Tab | null>(null);

  /** The tab's stored fields that start empty once it's named or unnamed: those at its own level. */
  function losing(tab: Tab): Field[] {
    return [...dataPaths(tab.fields ?? [])].filter(([f, p]) => !p.includes(".") && b.isKept(f as Field)).map(([f]) => f as Field);
  }
  /** Where the tab's fields go: under its label once named, else back to the level holding it. */
  const whereTo = (tab: Tab, i: number) => (tab.name ? containerOf(draft.schema, list) || b.name : titleOf(tab, i));

  // Focus goes back where the choice was made: the name once shown, else the checkbox.
  const refocus = async (i: number) => {
    await tick();
    (document.getElementById(`${uid}-name-${i}`) ?? document.getElementById(`${uid}-store-${i}`))?.focus();
  };
  /** Gives `tab` a name from its label, or takes it away, keeping references with their fields. */
  function apply(tab: Tab) {
    pending = null;
    const rewrite = bindRefs(draft.schema, draft.refMemory);
    if (tab.name) draft.set(tab, "name", undefined);
    else draft.set(tab, "name", apiName(tab.label ?? "", [...namesAtLevel(draft.schema, list), ...reservedAt(draft.schema, list)]));
    rewrite();
  }
  function toggle(tab: Tab) {
    if (losing(tab).length) pending = tab;
    else apply(tab);
  }
  /** A new name; an empty one is put back, since taking a name away moves fields (D6) and goes
   * through the checkbox, with its warning. */
  function rename(tab: Tab, input: HTMLInputElement) {
    const value = input.value.trim();
    if (!value) return void (input.value = tab.name ?? "");
    const rewrite = bindRefs(draft.schema, draft.refMemory);
    draft.set(tab, "name", value);
    rewrite();
  }
  /** A stored named tab's stored name, which code reading the API knows its fields under (D13). */
  const storedName = (tab: Tab) => (b.isKept(tab as Field) ? draft.identityOf(tab as Field)?.originPath.split(".").at(-1) : undefined);
  async function add() {
    field.tabs?.push({ label: "", fields: [] });
    await tick();
    document.getElementById(`${uid}-label-${tabs.length - 1}`)?.focus();
  }
  async function remove(i: number) {
    field.tabs?.splice(i, 1);
    await tick();
    document.getElementById(`${uid}-label-${Math.min(i, tabs.length - 1)}`)?.focus();
  }
</script>

{#each tabs as tab, i (i)}
  {@const title = titleOf(tab, i)}
  {@const saved = holdsKept(b, tab.fields ?? [])}
  {@const was = storedName(tab)}
  <fieldset class="tab">
    <legend>{title}</legend>
    <label class="line">
      <span>{t("builder.add.label")}</span>
      <input id="{uid}-label-{i}" type="text" required value={tab.label ?? ""} oninput={(e) => draft.set(tab, "label", e.currentTarget.value)} />
    </label>
    <label class="check">
      <input id="{uid}-store-{i}" type="checkbox" checked={!!tab.name !== (pending === tab)} onchange={() => toggle(tab)} />
      {t("builder.settings.storeUnder")}
    </label>
    {#if pending === tab}
      <div class="warn" role="status">
        {#each losing(tab) as f (f)}<p>{t("builder.moveTo.empty", { label: nameOf(f), where: whereTo(tab, i) })}</p>{/each}
        <div class="acts">
          <button
            type="button"
            onclick={() => {
              apply(tab);
              void refocus(i);
            }}>{t("builder.moveTo.anyway")}</button>
          <button
            type="button"
            class="quiet"
            onclick={() => {
              pending = null;
              void refocus(i);
            }}>{t("session.cancel")}</button>
        </div>
      </div>
    {:else if tab.name}
      <label class="line">
        <span>{t("builder.add.name")}</span>
        <input
          id="{uid}-name-{i}"
          type="text"
          class="mono"
          value={tab.name}
          aria-describedby={was ? `${uid}-keeps-${i}` : undefined}
          onchange={(e) => rename(tab, e.currentTarget)}
        />
      </label>
      {#if was}<p class="hint" id="{uid}-keeps-{i}">{t("builder.rename.keeps", { name: was })}</p>{/if}
    {/if}
    <button
      type="button"
      class="link"
      disabled={tabs.length === 1 || saved}
      aria-describedby={saved ? `${uid}-saved-${i}` : tabs.length === 1 ? `${uid}-last` : undefined}
      onclick={() => remove(i)}>{t("rows.remove", { row: title })}</button
    >
    {#if saved}<p class="hint" id="{uid}-saved-{i}">{t("builder.settings.holdsSaved")}</p>
    {:else if tabs.length === 1}<p class="hint" id="{uid}-last">{t("builder.settings.keepTab")}</p>{/if}
  </fieldset>
{/each}
<button type="button" class="link add" onclick={add}><span aria-hidden="true">+</span> {t("builder.settings.addTab")}</button>

<style>
  .tab {
    display: grid;
    gap: 0.5rem;
    min-width: 0;
    margin: 0;
    padding: 0.25rem 0 0.25rem 0.75rem;
    border: 0;
    border-left: 2px solid var(--c-line);
  }
  legend {
    float: left;
    width: 100%;
    padding: 0;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .line {
    display: grid;
    gap: 0.25rem;
    max-width: 32rem;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  .mono {
    font-family: var(--font-mono, monospace);
  }
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: flex-start;
    min-height: 1.5rem;
    margin: 0;
    font-weight: 400;
  }
  .check input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0.1875rem 0 0;
  }
  .warn {
    display: grid;
    gap: 0.5rem;
    max-width: 40rem;
    padding: 0.5rem 0.75rem;
    border-left: 3px solid var(--c-danger);
    background: var(--c-surface);
  }
  .warn p,
  .hint {
    margin: 0;
  }
  .hint {
    max-width: 40rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .acts {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  .quiet {
    background: none;
  }
  .link {
    justify-self: start;
    min-height: 1.5rem;
    padding: 0 0.25rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .link:disabled {
    color: var(--c-muted);
    text-decoration: none;
    cursor: not-allowed;
  }
</style>
