<script lang="ts">
  import { conditionHolds } from "#lib/form/conditions.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { isLayout, joinPath } from "./layout.ts";
  import { adminOf, formContext, listsHere } from "./props.ts";
  import { editorFor } from "./registry.ts";

  // A list of fields inside one data object: the document, a group's or a named tab's. A
  // layout among them gets the same object, since its children sit at this path too.
  let {
    fields,
    value = $bindable(),
    path,
    readOnly = false,
  }: { fields: Field[]; value: unknown; path: string; readOnly?: boolean } = $props();
  const obj = $derived(value as Record<string, unknown>);
  const context = formContext();
  const lists = listsHere();
  const state = (f: Field, p: string) => context.fieldState?.(f, p) ?? { readOnly: false, errors: [], access: { create: true, update: true } };
</script>

{#each fields as f, i (context.key?.(f, i) ?? i)}
  {@const Editor = editorFor(f)}
  <!-- Hidden in place, not filtered out: the loop is keyed by index (unless the form keys it),
       so a shorter list would hand one field's editor to the next. A hidden value stays, and
       is sent only if changed. -->
  {#if Editor && (isLayout(f) || f.name) && conditionHolds(f, lists(), context.doc?.())}
    {#snippet one()}
      {#if isLayout(f)}
        <Editor field={f} {path} bind:value readOnly={readOnly || !!adminOf(f).readOnly} errors={[]} access={{ create: true, update: true }} />
      {:else if f.name}
        {@const p = joinPath(path, f.name)}
        {@const s = state(f, p)}
        {@const name = f.name}
        <!-- Found by its data path: the error summary's links open and focus it. -->
        <div class="at" data-path={p}>
          <Editor
            field={f}
            path={p}
            bind:value={() => obj[name], (v) => ((obj[name] = v), context.edited?.(p))}
            readOnly={readOnly || s.readOnly}
            errors={s.errors}
            access={s.access}
          />
        </div>
      {/if}
    {/snippet}
    <!-- A frame (the builder's editor view) wraps each field, layouts too. -->
    {#if context.frame}{@render context.frame(f, f.name && !isLayout(f) ? joinPath(path, f.name) : path, one)}{:else}{@render one()}{/if}
  {/if}
{/each}

<style>
  /* Only a handle: the editor inside lays out as if it weren't there, a row's grid cell too. */
  .at {
    display: contents;
  }
</style>
