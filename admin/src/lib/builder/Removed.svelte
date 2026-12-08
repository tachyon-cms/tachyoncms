<script lang="ts">
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builder } from "./context.ts";
  import type { Draft } from "./draft.svelte.ts";
  import { holds, nameOf } from "./moves.ts";

  // "Removed when you save" (D5): nothing is gone until the review is confirmed, and Undo puts
  // each back where it was.
  let { draft }: { draft: Draft } = $props();
  const b = builder();
  const uid = $props.id();
  // A field whose container was removed after it comes back with the container's Undo.
  const shown = $derived(draft.removed.filter((r) => holds(draft.schema, r.list)));
</script>

{#if shown.length}
  <div class="removed">
    <p id="{uid}-head">{t("builder.removed")}</p>
    <ul aria-labelledby="{uid}-head">
      {#each shown as r (b.keyOf(r.field))}
        {@const key = b.keyOf(r.field)}
        <li>
          <span id="{uid}-{key}">{nameOf(r.field)}</span>
          <button
            type="button"
            data-undo={key}
            aria-describedby="{uid}-{key}"
            onclick={() => {
              draft.restore(r);
              b.focus(r.field, "toggle");
            }}>{t("list.undo")}</button
          >
        </li>
      {/each}
    </ul>
  </div>
{/if}

<style>
  .removed {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.75rem;
    align-items: center;
    margin-top: 1.25rem;
    padding: 0.5rem 0.75rem;
    border: 1px dashed var(--c-line);
    border-radius: 6px;
  }
  p {
    margin: 0;
    color: var(--c-muted);
  }
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 1rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    gap: 0.375rem;
    align-items: center;
    overflow-wrap: anywhere;
  }
  span {
    text-decoration: line-through;
  }
  button {
    min-height: 1.5rem;
    padding: 0.125rem 0.5rem;
  }
</style>
