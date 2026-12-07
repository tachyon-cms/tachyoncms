<script lang="ts">
  import { tick, untrack } from "svelte";
  import Relationship from "#lib/fields/Relationship.svelte";
  import { targetsOf } from "#lib/fields/relationship.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { isAllowedUri } from "./href.ts";

  export type DocLink = { relationTo: string; value: string };
  export type LinkAttrs = { href: string | null; doc: DocLink | null; newTab: boolean | null };

  // The link dialog (D17): a web address, checked as the server checks it, or a document
  // chosen by its title and stored by id, and whether it opens in a new tab. With `node`, it
  // only chooses a document, for a relationship node. A native modal: Escape cancels.
  let {
    field,
    node = false,
    initial,
    onapply,
    onremove,
    onclose,
  }: {
    field: Field;
    node?: boolean;
    /** The link being edited; none for a new one. */
    initial?: LinkAttrs;
    onapply: (attrs: LinkAttrs) => void;
    onremove?: () => void;
    onclose: () => void;
  } = $props();

  const id = $props.id();
  const targets = $derived(targetsOf(field).filter(Boolean));
  // The dialog opens on the link as it was; changes made meanwhile don't move it.
  const start = untrack(() => initial);
  let tab = $state<"web" | "doc">(untrack(() => node) || start?.doc ? "doc" : "web");
  let href = $state(start?.href ?? "");
  let doc = $state<DocLink | null>(start?.doc ?? null);
  let newTab = $state(!!start?.newTab);
  let problem = $state("");
  let el: HTMLDialogElement;
  const picker = $derived<Field>({ name: "doc", type: "relationship", label: t("richtext.link.document"), relationTo: targets });

  $effect(() => {
    el.showModal();
    return () => el.close();
  });

  async function pick(to: "web" | "doc", focus = false) {
    tab = to;
    problem = "";
    await tick();
    if (focus) el.querySelector<HTMLElement>(`#${id}-tab-${to}`)?.focus();
  }

  function onTabKey(e: KeyboardEvent) {
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
    e.preventDefault();
    void pick(e.key === "Home" ? "web" : e.key === "End" ? "doc" : tab === "web" ? "doc" : "web", true);
  }

  function apply(e: SubmitEvent) {
    e.preventDefault();
    if (tab === "web") {
      const h = href.trim();
      if (!isAllowedUri(h)) return void (problem = t("richtext.link.badHref"));
      return onapply({ href: h, doc: null, newTab: newTab || null });
    }
    if (!doc) return void (problem = t("richtext.link.noDoc"));
    onapply({ href: null, doc: { relationTo: doc.relationTo, value: doc.value }, newTab: node ? null : newTab || null });
  }
</script>

<dialog
  bind:this={el}
  aria-labelledby="{id}-title"
  oncancel={(e) => {
    e.preventDefault();
    onclose();
  }}
>
  <form onsubmit={apply} novalidate>
    <h2 id="{id}-title">{node ? t("richtext.node.relationship") : t("richtext.link.title")}</h2>
    {#if !node}
      <div class="tabs" role="tablist" aria-label={t("richtext.link.title")}>
        {#each [["web", t("richtext.link.web")], ["doc", t("richtext.link.doc")]] as [key, name] (key)}
          <button
            type="button"
            role="tab"
            id="{id}-tab-{key}"
            aria-selected={tab === key}
            aria-controls="{id}-panel-{key}"
            tabindex={tab === key ? 0 : -1}
            onclick={() => pick(key as "web" | "doc")}
            onkeydown={onTabKey}>{name}</button
          >
        {/each}
      </div>
    {/if}
    {#if tab === "web"}
      <div class="panel" role="tabpanel" id="{id}-panel-web" aria-labelledby="{id}-tab-web">
        <label for="{id}-href">{t("richtext.link.web")}</label>
        <!-- svelte-ignore a11y_autofocus -->
        <input
          id="{id}-href"
          type="text"
          inputmode="url"
          autocomplete="url"
          spellcheck="false"
          autofocus
          bind:value={href}
          aria-invalid={problem ? "true" : undefined}
          aria-describedby={problem ? `${id}-problem` : undefined}
        />
      </div>
    {:else}
      <div class="panel" role={node ? undefined : "tabpanel"} id="{id}-panel-doc" aria-labelledby={node ? undefined : `${id}-tab-doc`}>
        <Relationship field={picker} path="link" bind:value={doc} readOnly={false} errors={problem ? [problem] : []} access={{ create: true, update: true }} />
      </div>
    {/if}
    {#if problem && tab === "web"}<p class="field-error" id="{id}-problem">{problem}</p>{/if}
    {#if !node}
      <label class="check"><input type="checkbox" bind:checked={newTab} />{t("richtext.link.newTab")}</label>
    {/if}
    <div class="foot">
      {#if onremove}<button type="button" class="danger" onclick={onremove}>{t("richtext.link.remove")}</button>{/if}
      <span class="gap"></span>
      <button type="button" onclick={onclose}>{t("session.cancel")}</button>
      <button type="submit" class="primary">{node ? t("richtext.node.insert") : initial ? t("richtext.link.update") : t("richtext.link.add")}</button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(32rem, calc(100vw - 2rem));
    box-sizing: border-box;
    padding: 1.25rem 1.5rem 1.5rem;
    border: 1px solid var(--c-border);
    border-radius: 8px;
    background: var(--c-surface);
    color: var(--c-text);
  }
  dialog::backdrop {
    background: rgb(17 19 21 / 0.6);
  }
  h2 {
    margin: 0 0 1rem;
    font-size: 1.25rem;
  }
  .tabs {
    display: flex;
    gap: 1.25rem;
    margin-bottom: 1rem;
    border-bottom: 1px solid var(--c-line);
  }
  [role="tab"] {
    margin-bottom: -1px;
    padding: 0.375rem 0 0.5rem;
    border: 0;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    background: none;
    color: var(--c-muted);
    font-weight: 600;
  }
  [role="tab"][aria-selected="true"] {
    border-bottom-color: var(--c-accent);
    color: var(--c-text);
  }
  .panel label {
    display: block;
    margin-bottom: 0.25rem;
    font-weight: 600;
  }
  .panel input {
    width: 100%;
    box-sizing: border-box;
  }
  .field-error {
    margin: 0.375rem 0 0;
  }
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    margin-top: 1rem;
  }
  .foot {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1.5rem;
  }
  .gap {
    flex: 1;
  }
  .danger {
    color: var(--c-danger);
  }
</style>
