<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "./Check.svelte";
  import Condition from "./Condition.svelte";
  import { setAdmin } from "./write.ts";

  // Display (D8): Width, "Show in the sidebar" (top level only), Hidden, Read-only, Show only
  // when… (`at`: the field's level, as `levelOf` gives it).
  let { draft, field, top, at, stored }: { draft: Draft; field: Field; top: boolean; at: string; stored: Field | undefined } = $props();
  const uid = $props.id();
  const admin = $derived((field.admin ?? {}) as Record<string, unknown>);
  const PRESETS = ["25%", "33%", "50%", "66%", "75%", "100%"];
  const width = $derived(typeof admin.width === "string" ? admin.width : undefined);
  let custom = $state(false);
  // Full width is what no width means, so 100% stores nothing, unless 100% is what's stored.
  const full = $derived((stored?.admin as Record<string, unknown> | undefined)?.width === "100%" ? undefined : "100%");
  const picked = $derived(custom || (width !== undefined && !PRESETS.includes(width)) ? "custom" : (width ?? "100%"));
  function pick(v: string) {
    custom = v === "custom";
    if (!custom) setAdmin(draft, field, "width", v, full);
  }
</script>

<div class="width">
  <label class="line">
    <span>{t("builder.settings.width")}</span>
    <select value={picked} onchange={(e) => pick(e.currentTarget.value)}>
      {#each PRESETS as p (p)}<option value={p}>{p}</option>{/each}
      <option value="custom">{t("builder.settings.widthCustom")}</option>
    </select>
  </label>
  {#if picked === "custom"}
    <label class="line">
      <span>{t("builder.settings.widthValue")}</span>
      <input
        type="text"
        class="short"
        aria-describedby="{uid}-width"
        value={width ?? ""}
        oninput={(e) => setAdmin(draft, field, "width", e.currentTarget.value.trim() || undefined)}
      />
    </label>
    <p class="hint" id="{uid}-width">{t("builder.settings.widthHint")}</p>
  {/if}
</div>
{#if top}
  <Check label={t("builder.settings.sidebar")} checked={admin.position === "sidebar"} onchange={(on) => setAdmin(draft, field, "position", on ? "sidebar" : undefined, "main")} />
{/if}
<Check label={t("builder.settings.hidden")} checked={admin.hidden === true} onchange={(on) => setAdmin(draft, field, "hidden", on, false)} />
<Check label={t("builder.settings.readOnly")} checked={admin.readOnly === true} onchange={(on) => setAdmin(draft, field, "readOnly", on, false)} />
<Condition {draft} {field} {at} />

<style>
  .width {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: end;
  }
  .line {
    display: grid;
    gap: 0.25rem;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  .short {
    width: 8rem;
  }
  .hint {
    flex-basis: 100%;
    margin: 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
</style>
