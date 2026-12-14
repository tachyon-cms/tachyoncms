<script lang="ts">
  import { untrack } from "svelte";
  import { parseNumber } from "#lib/fields/props.ts";
  import { t } from "#lib/i18n/t.ts";
  import { count } from "./write.ts";

  // A number setting typed as text (as step 1's Number editor is): only a value that reads is
  // written, empty removes it, and anything else is marked, with why, until fixed. `error`: the
  // caller's own reason a value that reads isn't taken.
  let {
    id: given,
    label,
    value,
    whole = false,
    error = "",
    onwrite,
  }: { id?: string; label: string; value: unknown; whole?: boolean; error?: string; onwrite: (n: number | undefined) => void } = $props();
  const own = $props.id();
  const id = $derived(given ?? own);
  const show = (v: unknown) => (typeof v === "number" ? String(v) : "");
  let text = $state(untrack(() => show(value)));
  // A value from elsewhere (an undo, a type change) replaces what's typed.
  $effect(() => {
    const v = show(value);
    untrack(() => {
      if (read(text) !== (v === "" ? undefined : Number(v))) text = v;
    });
  });
  const read = (s: string) => (whole ? count(s) : s.trim() ? parseNumber(s) : undefined);
  const bad = $derived(read(text) === null);
  const why = $derived(bad ? t("fields.error", { label, message: whole ? t("check.integer") : t("check.number") }) : error);
</script>

<span class="num">
  <label for={id}>{label}</label>
  <input
    {id}
    type="text"
    inputmode={whole ? "numeric" : "decimal"}
    aria-invalid={why ? "true" : undefined}
    aria-describedby={why ? `${id}-why` : undefined}
    bind:value={text}
    oninput={() => {
      const n = read(text);
      if (n !== null) onwrite(n);
    }}
  />
  {#if why}<span class="why" id="{id}-why">{why}</span>{/if}
</span>

<style>
  .num {
    display: grid;
    align-content: start;
    gap: 0.25rem;
  }
  label {
    margin: 0;
  }
  input {
    width: 8rem;
  }
  .why {
    max-width: 12rem;
    color: var(--c-danger);
    font-size: 0.875rem;
  }
</style>
