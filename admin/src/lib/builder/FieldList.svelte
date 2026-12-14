<script lang="ts">
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import AddField from "./AddField.svelte";
  import { builder } from "./context.ts";
  import type { Draft } from "./draft.svelte.ts";
  import FieldRow from "./FieldRow.svelte";
  import { inRows, levelOf, namesAtLevel } from "./moves.ts";

  // One level of the field list (D5, D17): its rows, then what adds a field to it.
  let {
    draft,
    list,
    label,
    depth,
    selected,
    onselect,
  }: { draft: Draft; list: Field[]; label: string; depth: number; selected: Field | null; onselect: (f: Field | null) => void } = $props();
  const b = builder();
  let adding = $state(false);
</script>

<ol aria-label={t("builder.fieldsIn", { label })} class:nested={depth > 0}>
  {#each list as field, index (b.keyOf(field))}
    <FieldRow {draft} {list} {field} {index} {depth} {selected} {onselect} />
  {/each}
</ol>
<button type="button" class="add" class:nested={depth > 0} disabled={b.locked} onclick={() => (adding = true)}>
  <span aria-hidden="true">+</span>
  {depth > 0 ? t("builder.addTo", { label }) : t("builder.add.submit")}
</button>
{#if adding}
  {@const kind = draft.schema.kind}
  <AddField
    place={{ top: levelOf(draft.schema, list) === "" && kind !== "block", inList: inRows(draft.schema, list), global: kind === "global" }}
    world={b.world}
    taken={namesAtLevel(draft.schema, list)}
    to={label}
    schema={draft.schema}
    {list}
    onadd={(f) => {
      list.push(f);
      adding = false;
      // The proxy the list now holds, which the row is keyed by.
      const added = list[list.length - 1];
      onselect(added);
      b.focus(added, "label");
    }}
    onclose={() => (adding = false)}
    locked={b.locked}
  />
{/if}

<style>
  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  /* Each level hangs off a rule, so depth reads at a glance. */
  ol.nested {
    margin: 0.25rem 0 0 1.25rem;
    padding-left: 0.75rem;
    border-left: 2px solid var(--c-line);
  }
  .add {
    margin: 0.5rem 0 0;
  }
  .add.nested {
    margin: 0.25rem 0 0.5rem 2rem;
    min-height: 1.5rem;
    padding: 0.25rem 0.5rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  @media (width < 600px) {
    ol.nested {
      margin-left: 0.375rem;
      padding-left: 0.375rem;
    }
    .add.nested {
      margin-left: 0.75rem;
    }
  }
</style>
