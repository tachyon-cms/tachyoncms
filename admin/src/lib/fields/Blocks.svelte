<script lang="ts">
  import { tick } from "svelte";
  import { nameAt } from "#lib/form/conditions.ts";
  import { withoutLocked } from "#lib/form/locks.ts";
  import { t } from "#lib/i18n/t.ts";
  import { blockLabel, copyRow, newRow, resolveBlocks } from "#lib/schema/blocks.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import { type FieldProps, formContext, listsHere, lockedAt } from "./props.ts";
  import Rows from "./Rows.svelte";

  type Obj = Record<string, unknown>;

  // A blocks field (D14b): rows each of a block type, headed by the type and its first text,
  // added from a menu of the types.
  let { field, path, value = $bindable(), readOnly, errors }: FieldProps = $props();
  const id = $props.id();
  const lists = listsHere();
  const form = formContext();
  // The form hands blocks already resolved; resolving again changes nothing.
  const blocks = $derived(resolveBlocks(field, form.schemas, nameAt(path, lists())));
  const blockOf = (row: unknown) => blocks.find((b) => b.slug === (row as Obj | null)?.blockType);
  // A type with a field the user can't write can't be added: the save would be refused.
  const addable = $derived(blocks.filter((b) => !lockedAt(form, field, path).blocks.includes(b.slug)));

  function titleOf(row: unknown): string {
    const b = blockOf(row);
    if (!b) return t("rows.unknownType", { type: String((row as Obj | null)?.blockType ?? "") });
    // A textarea is text too: a block of only long text is named by it.
    const text = dataFields(b.fields).find((f) => (f.type === "text" || f.type === "textarea") && f.name);
    const v = text ? (row as Obj)[text.name!] : undefined;
    return typeof v === "string" && v.trim() ? t("rows.blockTitle", { label: blockLabel(b), text: v.trim() }) : blockLabel(b);
  }
  const nameOf = (row: unknown, i: number) => t("rows.blockName", { title: titleOf(row), n: i + 1 });

  let menu = $state(false);
  let toggle = $state<HTMLButtonElement>();
  let list = $state<HTMLElement>();
  let holder = $state<HTMLElement>();
  async function openMenu() {
    menu = !menu;
    await tick();
    if (menu) list?.querySelector("button")?.focus();
  }
  /** Focus left the menu, by Tab or otherwise: close it. Read once focus has landed, since
   * WebKit gives no `relatedTarget` when focus goes to the page itself. A press inside the
   * menu blurs too in WebKit, which doesn't focus a clicked button, so that one is let be. */
  let pressing = false;
  function leave() {
    setTimeout(() => {
      if (menu && !pressing && !holder?.contains(document.activeElement)) close(false);
    });
  }
  function close(refocus: boolean) {
    menu = false;
    if (refocus) toggle?.focus();
  }
</script>

<!-- Safari doesn't focus a clicked button, so a click elsewhere is watched for, not focus. -->
<svelte:window
  onpointerdown={(e) => menu && !holder?.contains(e.target as Node) && close(false)}
  onpointerup={() => setTimeout(() => (pressing = false))}
  onpointercancel={() => (pressing = false)}
/>

<Rows
  {field}
  {path}
  bind:value
  {readOnly}
  {errors}
  fieldsOf={(row) => blockOf(row)?.fields}
  {titleOf}
  {nameOf}
  copy={(row) => copyRow(row, blockOf(row)?.fields ?? [], true, form.schemas)}
>
  {#snippet add(insert, full, note)}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="menu"
      onkeydown={(e) => e.key === "Escape" && menu && (e.preventDefault(), close(true))}
      bind:this={holder}
      onpointerdown={() => (pressing = true)}
      onfocusout={leave}
    >
      <button
        type="button"
        bind:this={toggle}
        disabled={full || !addable.length}
        aria-expanded={menu}
        aria-controls="{id}-menu"
        aria-describedby={full ? note : undefined}
        onclick={openMenu}
      >
        {t("rows.addBlock")}<Icon name="chevron" />
      </button>
      <ul id="{id}-menu" bind:this={list} hidden={!menu}>
        {#each addable as b (b.slug)}
          <li>
            <button
              type="button"
              onclick={() => {
                close(false);
                insert(withoutLocked(b.fields, newRow(b.fields, form.schemas, b.slug), path, (p) => lockedAt(form, field, p), form.schemas));
              }}>{blockLabel(b)}</button
            >
          </li>
        {/each}
      </ul>
    </div>
  {/snippet}
</Rows>

<style>
  .menu {
    position: relative;
  }
  .menu > button {
    display: inline-flex;
    gap: 0.375rem;
    align-items: center;
  }
  ul {
    position: absolute;
    z-index: 5;
    top: calc(100% + 0.25rem);
    left: 0;
    min-width: 12rem;
    margin: 0;
    padding: 0.25rem;
    border: 1px solid var(--c-border);
    border-radius: 6px;
    background: var(--c-surface);
    box-shadow: 0 6px 20px rgb(17 19 21 / 0.14);
    list-style: none;
  }
  ul button {
    display: block;
    width: 100%;
    border: 0;
    border-radius: 4px;
    background: none;
    text-align: left;
  }
  ul button:hover,
  ul button:focus-visible {
    background: var(--c-bg);
  }
  ul[hidden] {
    display: none;
  }
</style>
