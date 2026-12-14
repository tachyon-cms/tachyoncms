<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import type { Draft } from "../draft.svelte.ts";

  // Permalink (D9): `url`, with a picker that puts `{field}` where the cursor is, for each
  // top-level stored text or slug field; the server's rules for it are checked as it's typed.
  let { draft, label, errors }: { draft: Draft; label: string; errors: string[] } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const url = $derived(typeof s.url === "string" ? s.url : "");
  const fields = $derived(
    dataFields(s.fields)
      .filter((f) => !!f.name && typeof f.virtual !== "string" && ((f.type === "text" && f.hasMany !== true) || f.type === "slug"))
      .filter((f, i, all) => all.findIndex((g) => g.name === f.name) === i),
  );
  let input = $state<HTMLInputElement>();
  const write = (text: string) => draft.set(s, "url", text || undefined);

  async function insert(e: Event & { currentTarget: HTMLSelectElement }) {
    const name = e.currentTarget.value;
    e.currentTarget.value = "";
    if (!name || !input) return;
    const at = input.selectionStart ?? url.length;
    const end = input.selectionEnd ?? at;
    write(`${url.slice(0, at)}{${name}}${url.slice(end)}`);
    await tick();
    const caret = at + name.length + 2;
    input.focus();
    input.setSelectionRange(caret, caret);
  }
</script>

<div class="sentence">
  <input
    bind:this={input}
    id="setting-url"
    type="text"
    size="32"
    aria-label={label}
    value={url}
    aria-invalid={errors.length ? "true" : undefined}
    aria-describedby={errors.length ? `${uid}-why` : undefined}
    oninput={(e) => write(e.currentTarget.value)}
  />
  <label for="{uid}-insert">{t("builder.settings.insert")}</label>
  <select id="{uid}-insert" onchange={insert}>
    <option value=""></option>
    {#each fields as f (f.name)}<option value={f.name}>{fieldLabel(f)}</option>{/each}
  </select>
</div>
{#if errors.length}<p class="field-error" id="{uid}-why">{errors.join(" ")}</p>{/if}
