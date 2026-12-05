<script lang="ts">
  import { untrack } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import Chips from "./Chips.svelte";
  import Field from "./Field.svelte";
  import { reportInvalid } from "./invalid.svelte.ts";
  import { adminOf, parseNumber, type FieldProps } from "./props.ts";

  // A text box, not `type="number"`: those drop a partial entry like "1." or "-" and change
  // the value when the page scrolls over them (D14).
  let { field, path, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const show = (v: unknown) => (typeof v === "number" ? String(v) : "");
  let text = $state(show(value));
  let wrong = $state(false);
  const list = $derived(Array.isArray(value) ? (value as number[]) : []);
  const problem = $derived(!field.hasMany && text.trim() !== "" && parseNumber(text) === null ? t("check.number") : "");
  // A read-only field isn't saved, so what it shows never blocks a save.
  reportInvalid(() => path, () => (readOnly ? "" : problem));
  let seen = value;

  // A new value from outside (the server's answer) replaces what's shown, unless it's what's
  // typed already. The same value handed back by a save leaves even an unreadable entry be.
  $effect(() => {
    const v = value;
    untrack(() => {
      if (v === seen) return;
      seen = v;
      if (!field.hasMany && parseNumber(text) !== v) text = show(v);
    });
  });

  function input(s: string) {
    text = s;
    const n = parseNumber(s);
    if (n !== null || s.trim() === "") value = n;
  }
</script>

<Field {field} errors={wrong ? [...errors, t("check.number")] : errors} {readOnly} {compact}>
  {#snippet children(a)}
    {#if field.hasMany}
      <Chips
        {a}
        {readOnly}
        placeholder={adminOf(field).placeholder}
        items={list}
        onadd={(s) => {
          const n = parseNumber(s);
          wrong = n === null;
          if (n !== null) value = [...list, n];
          return n !== null;
        }}
        onremove={(i) => (value = list.toSpliced(i, 1))}
      />
    {:else}
      <input
        {...a}
        type="text"
        inputmode={field.integer ? "numeric" : "decimal"}
        readonly={readOnly}
        placeholder={adminOf(field).placeholder}
        value={text}
        oninput={(e) => input(e.currentTarget.value)}
        onblur={() => (wrong = !!problem)}
      />
    {/if}
  {/snippet}
</Field>
