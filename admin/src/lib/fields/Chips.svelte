<script lang="ts">
  import type { Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import type { Attrs } from "./Field.svelte";

  // A list of values typed one at a time (D14 `hasMany`): Enter adds what's typed, Backspace in
  // an empty box takes the last off, and each chip has its own Remove button.
  let {
    a,
    items,
    labels = items.map(String),
    readOnly,
    placeholder,
    onadd,
    onremove,
    children,
  }: {
    a: Attrs;
    items: unknown[];
    /** What each item shows; the items themselves by default. */
    labels?: string[];
    readOnly: boolean;
    placeholder?: string;
    /** Takes what was typed; false keeps it in the box (it isn't a value this field takes). */
    onadd?: (text: string) => boolean;
    onremove: (index: number) => void;
    /** What adds a value, in place of the text box (a combobox). */
    children?: Snippet;
  } = $props();
  let text = $state("");

  function keydown(e: KeyboardEvent) {
    if (readOnly) return;
    if (e.key === "Enter") {
      e.preventDefault();
      if (text.trim() && onadd?.(text.trim())) text = "";
    } else if (e.key === "Backspace" && text === "" && items.length) {
      onremove(items.length - 1);
    }
  }
</script>

<div class="chips">
  {#if items.length}
    <ul>
      {#each labels as label, i (i)}
        <li>
          <span>{label}</span>
          {#if !readOnly}
            <button type="button" aria-label={t("fields.remove", { label })} onclick={() => onremove(i)}>×</button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#if children}{@render children()}{:else}
    <input {...a} type="text" readonly={readOnly} {placeholder} bind:value={text} onkeydown={keydown} />
  {/if}
</div>

<style>
  .chips {
    flex: 1;
    min-width: 0;
  }
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0.375rem;
    margin: 0 0 0.375rem;
    padding: 0;
    list-style: none;
  }
  li {
    display: inline-flex;
    align-items: center;
    gap: 0.25rem;
    padding: 0 0 0 0.5rem;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    background: var(--c-surface);
    overflow-wrap: anywhere;
  }
  button {
    min-width: 1.5rem;
    min-height: 1.5rem;
    padding: 0 0.375rem;
    border: 0;
    background: none;
    font-size: 1.125rem;
    line-height: 1;
  }
</style>
