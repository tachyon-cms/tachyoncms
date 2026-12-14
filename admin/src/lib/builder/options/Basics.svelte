<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { builder } from "../context.ts";
  import { dataPaths, type Draft } from "../draft.svelte.ts";
  import { bindRefs, namedPath, readersOf } from "../refs.ts";
  import { changeTypes, keysLost, typeName } from "../types.ts";
  import Check from "./Check.svelte";
  import { setAdmin } from "./write.ts";

  // Basics (D8): Label, the name in the API with its [Change] (D13), Required, Help text,
  // Placeholder, Change type, and the few settings a scalar kind has besides its rules.
  // `fixedType`: users' name, which keeps its kind and its name (D9).
  let { draft, field, fixedType = false }: { draft: Draft; field: Field; fixedType?: boolean } = $props();
  const b = builder();
  const uid = $props.id();
  const hasLabel = $derived(field.type !== "row" && field.type !== "tabs");
  const named = $derived(!["row", "collapsible", "tabs"].includes(field.type));
  const holdsValue = $derived(named && field.type !== "join" && typeof field.virtual !== "string");
  const admin = $derived((field.admin ?? {}) as Record<string, unknown>);
  const PLACEHOLDER = ["text", "textarea", "number", "email", "url", "select"];
  const kinds = $derived(changeTypes(field, b.world));

  // Name [Change] (D13): a saved field's stored name, which code reading the API knows it by.
  let changing = $state(false);
  const stored = $derived.by(() => {
    const id = draft.identityOf(field);
    return id && b.isKept(field) ? id.originPath : undefined;
  });
  let nameInput = $state<HTMLInputElement>();
  async function change() {
    changing = true;
    await tick();
    nameInput?.focus();
  }
  const warning = $derived(t("builder.rename.keeps", { name: "\u0000" }).split("\u0000"));
  // Others name it as conditions do: no block slugs, as stored before this draft.
  const readers = $derived.by(() => {
    if (!changing || !stored) return [];
    const path = draft.baseline ? namedPath(draft.baseline, stored) : undefined;
    return path ? readersOf(b.world, draft.schema, path) : [];
  });
  function rename(e: Event & { currentTarget: HTMLInputElement }) {
    // Each reference is bound to the field it names first, then follows that field's new path.
    const rewrite = bindRefs(draft.schema, draft.refMemory);
    draft.set(field, "name", e.currentTarget.value.trim());
    rewrite();
  }

  function retype(to: string) {
    for (const key of keysLost(field.type, to)) draft.set(field, key, undefined);
    if (!PLACEHOLDER.includes(to)) setAdmin(draft, field, "placeholder", undefined);
    // "The person who creates it" is a users link's alone; its rules stay, as unticking keeps them.
    if (field.default === "$user.id") draft.set(field, "default", undefined);
    draft.set(field, "type", to);
  }

  // A slug is made from a top-level single text field.
  const sources = $derived(
    field.type === "slug"
      ? ([...dataPaths(draft.schema.fields)] as [Field, string][]).filter(([f, p]) => !p.includes(".") && f.type === "text" && f.hasMany !== true && typeof f.virtual !== "string")
      : [],
  );
  const LANGUAGES = ["html", "css", "javascript", "typescript", "json", "rust", "python", "sql", "markdown"];
</script>

{#if hasLabel}
  <label class="line">
    <span>{field.type === "collapsible" ? t("builder.add.sectionTitle") : t("builder.add.label")}</span>
    <input type="text" data-act="label" required={field.type === "collapsible"} value={field.label ?? ""} oninput={(e) => draft.set(field, "label", e.currentTarget.value || undefined)} />
  </label>
{/if}
{#if named}
  {#if changing}
    <label class="line">
      <span>{t("builder.add.name")}</span>
      <input type="text" class="mono" bind:this={nameInput} value={field.name ?? ""} aria-describedby={stored ? `${uid}-keeps` : undefined} onchange={rename} />
    </label>
    {#if stored}
      <p class="hint" id="{uid}-keeps">{warning[0]}<code>{stored.split(".").at(-1)}</code>{warning[1]}</p>
      {#each readers as r, i (i)}<p class="hint warn">{r}</p>{/each}
    {/if}
  {:else}
    <p class="name">
      {t("builder.add.nameIs")} <code>{field.name}</code>
      {#if !fixedType}<button type="button" class="link" onclick={change}>{t("builder.add.change")}</button>{/if}
    </p>
  {/if}
{/if}
{#if holdsValue}
  <Check label={t("builder.add.required")} checked={field.required === true} onchange={(on) => draft.set(field, "required", on, false)} />
{/if}
{#if field.type !== "row" && field.type !== "tabs"}
  <label class="line">
    <span>{t("builder.settings.helpText")}</span>
    <input type="text" value={admin.description ?? ""} oninput={(e) => setAdmin(draft, field, "description", e.currentTarget.value || undefined)} />
  </label>
{/if}
{#if PLACEHOLDER.includes(field.type) && typeof field.virtual !== "string"}
  <label class="line">
    <span>{t("builder.settings.placeholder")}</span>
    <input type="text" value={admin.placeholder ?? ""} oninput={(e) => setAdmin(draft, field, "placeholder", e.currentTarget.value || undefined)} />
  </label>
{/if}
{#if field.type === "code"}
  <label class="line">
    <span>{t("builder.settings.language")}</span>
    <input type="text" list="{uid}-languages" value={field.language ?? ""} oninput={(e) => draft.set(field, "language", e.currentTarget.value.trim() || undefined)} />
    <datalist id="{uid}-languages">
      {#each LANGUAGES as l (l)}<option value={l}></option>{/each}
    </datalist>
  </label>
{/if}
{#if sources.length}
  <label class="line">
    <span>{t("builder.add.madeFrom")}</span>
    <select value={sources.some(([, p]) => p === field.from) ? field.from : ""} onchange={(e) => draft.set(field, "from", e.currentTarget.value || undefined)}>
      {#if !sources.some(([, p]) => p === field.from)}<option value=""></option>{/if}
      {#each sources as [f, p] (p)}<option value={p}>{fieldLabel(f)}</option>{/each}
    </select>
  </label>
{/if}
{#if holdsValue && !fixedType}
  {#if kinds.length}
    <label class="line">
      <span>{t("builder.settings.changeType")}</span>
      <select value={field.type} onchange={(e) => retype(e.currentTarget.value)}>
        {#each [field.type, ...kinds] as k (k)}<option value={k}>{typeName({ ...field, type: k })}</option>{/each}
      </select>
    </label>
  {:else}
    <p class="hint">{t("builder.settings.changeTypeNo")}</p>
  {/if}
{/if}

<style>
  .line {
    display: grid;
    gap: 0.25rem;
    max-width: 32rem;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  .mono,
  code {
    font-family: var(--font-mono, monospace);
  }
  code {
    font-size: 0.8125rem;
    overflow-wrap: anywhere;
  }
  .name,
  .hint {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .hint {
    max-width: 40rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .hint.warn {
    color: var(--c-text);
  }
  .link {
    min-height: 1.5rem;
    padding: 0 0.25rem;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
</style>
