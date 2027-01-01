<script lang="ts">
  import { sizeOf } from "#lib/schema/width.ts";
  import { place } from "#lib/form/errors.ts";
  import { t } from "#lib/i18n/t.ts";
  import Fields from "./Fields.svelte";
  import { joinPath } from "./layout.ts";
  import { adminOf, type FieldProps, formContext, listsHere } from "./props.ts";
  import { nameAt } from "#lib/form/conditions.ts";

  let { field, path, value = $bindable(), readOnly }: FieldProps = $props();
  const id = $props.id();
  const tabs = $derived(field.tabs ?? []);
  const obj = $derived(value as Record<string, unknown>);
  const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
  let selected = $state(0);
  // The tabs can shrink under a selection (the schema read again); the last one stands in.
  const current = $derived(Math.min(selected, tabs.length - 1));
  const buttons: HTMLButtonElement[] = $state([]);

  const context = formContext();
  const lists = listsHere();
  // The form asks for a tab, to show an error or focus a field inside: the first asked for.
  $effect.pre(() => {
    const i = tabs.findIndex((tab) => context.open?.has(tab));
    if (i >= 0) selected = i;
  });
  // Whether an error now sits in the tab, so its name can say so.
  const hasErrors = (tab: (typeof tabs)[number]) => {
    const prefix = tab.name ? joinPath(path, tab.name) : path;
    const where = { doc: context.doc?.() ?? {}, lists: lists(), prefix, name: nameAt(prefix, lists()) };
    return (context.errorPaths?.() ?? []).some((p) => place(tab.fields, p, where, context.schemas));
  };

  // A named tab nests its fields like a group, so it needs an object to land in, as a group does.
  $effect.pre(() => {
    for (const tab of tabs) if (tab.name && !isObj(obj[tab.name])) obj[tab.name] = {};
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

<div class="tabs" style:max-width={sizeOf(adminOf(field).width)}>
  <div role="tablist">
    {#each tabs as tab, i (i)}
      <button
        bind:this={buttons[i]}
        type="button"
        role="tab"
        id="{id}-tab-{i}"
        aria-selected={i === current}
        aria-label={hasErrors(tab) ? `${tab.label} ${t("fields.hasErrors")}` : undefined}
        aria-controls="{id}-panel-{i}"
        tabindex={i === current ? 0 : -1}
        onclick={() => (selected = i)}
        {onkeydown}
        >{tab.label}{#if hasErrors(tab)}<span class="dot" aria-hidden="true"></span>{/if}</button
      >
    {/each}
  </div>
  {#each tabs as tab, i (i)}
    <!-- Every panel stays drawn, the others hidden: an editor holding something it couldn't
         read must stay to say so. -->
    <div role="tabpanel" id="{id}-panel-{i}" aria-labelledby="{id}-tab-{i}" tabindex="0" class="panel" hidden={i !== current}>
      {#if !tab.name}
        <Fields fields={tab.fields} {path} {readOnly} bind:value />
      {:else if isObj(obj[tab.name])}
        <Fields fields={tab.fields} path={joinPath(path, tab.name)} {readOnly} bind:value={obj[tab.name]} />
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
  .dot {
    display: inline-block;
    width: 0.5rem;
    height: 0.5rem;
    margin-left: 0.375rem;
    border-radius: 50%;
    background: var(--c-danger);
    vertical-align: middle;
  }
  .panel {
    padding: 1rem 0 0;
  }
</style>
