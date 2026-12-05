<script lang="ts">
  import Fields from "./Fields.svelte";
  import { joinPath } from "./layout.ts";
  import { adminOf, type FieldProps } from "./props.ts";

  let { field, path, value = $bindable(), readOnly }: FieldProps = $props();
  const id = $props.id();
  const tabs = $derived(field.tabs ?? []);
  const obj = $derived(value as Record<string, unknown>);
  const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
  let selected = $state(0);
  // The tabs can shrink under a selection (the schema read again); the last one stands in.
  const current = $derived(Math.min(selected, tabs.length - 1));
  const buttons: HTMLButtonElement[] = $state([]);

  // A named tab nests its fields like a group, so it needs an object to land in, as a group does.
  $effect.pre(() => {
    for (const t of tabs) if (t.name && !isObj(obj[t.name])) obj[t.name] = {};
  });

  // The ARIA tabs pattern, selecting as focus moves.
  function onkeydown(e: KeyboardEvent) {
    const n = tabs.length;
    selected = current;
    const to = { ArrowRight: current + 1, ArrowLeft: current - 1 + n, Home: 0, End: n - 1 }[e.key];
    if (to == null) return;
    e.preventDefault();
    selected = to % n;
    buttons[selected]?.focus();
  }
</script>

<div class="tabs" style:max-width={adminOf(field).width}>
  <div role="tablist">
    {#each tabs as t, i (i)}
      <button
        bind:this={buttons[i]}
        type="button"
        role="tab"
        id="{id}-tab-{i}"
        aria-selected={i === current}
        aria-controls="{id}-panel-{i}"
        tabindex={i === current ? 0 : -1}
        onclick={() => (selected = i)}
        {onkeydown}>{t.label}</button
      >
    {/each}
  </div>
  {#each tabs as t, i (i)}
    <!-- Every panel stays drawn, the others hidden: an editor holding something it couldn't
         read must stay to say so. -->
    <div role="tabpanel" id="{id}-panel-{i}" aria-labelledby="{id}-tab-{i}" tabindex="0" class="panel" hidden={i !== current}>
      {#if !t.name}
        <Fields fields={t.fields} {path} {readOnly} bind:value />
      {:else if isObj(obj[t.name])}
        <Fields fields={t.fields} path={joinPath(path, t.name)} {readOnly} bind:value={obj[t.name]} />
      {/if}
    </div>
  {/each}
</div>

<style>
  .tabs {
    margin: 0 0 1.25rem;
  }
  [role="tablist"] {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem;
    border-bottom: 1px solid var(--c-line);
  }
  [role="tab"] {
    min-height: 2.75rem;
    padding: 0.5rem 1rem;
    border: 1px solid transparent;
    border-bottom: 0;
    border-radius: 4px 4px 0 0;
    margin-bottom: -1px;
    background: none;
    color: var(--c-muted);
    font: inherit;
    cursor: pointer;
  }
  [role="tab"][aria-selected="true"] {
    border-color: var(--c-line);
    background: var(--c-surface);
    color: var(--c-text);
    font-weight: 600;
  }
  .panel {
    padding: 1rem 0 0;
  }
</style>
