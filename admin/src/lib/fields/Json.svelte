<script lang="ts">
  import { untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import Field from "./Field.svelte";
  import { reportInvalid } from "./invalid.svelte.ts";
  import type { FieldProps } from "./props.ts";

  // Edited as text and parsed when the box is left; what's sent is the parsed value.
  let { field, path, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const show = (v: unknown) => (v == null ? "" : JSON.stringify(v, null, 2));
  let text = $state(show(value));
  let wrong = $state("");
  // Known as it's typed, so a save can refuse text that was never left.
  const problem = $derived.by(() => {
    try {
      if (text.trim()) JSON.parse(text);
      return "";
    } catch (e) {
      return t("fields.json.invalid", { message: (e as Error).message });
    }
  });
  // A read-only field isn't saved, so what it shows never blocks a save.
  reportInvalid(() => path, () => (readOnly ? "" : problem));
  let seen = canonicalJson(value);

  // A new value from outside replaces the text, unless the text already says it. A save hands
  // back a new copy of the same value, which leaves even unreadable text be.
  $effect(() => {
    const v = value;
    const c = canonicalJson(v);
    untrack(() => {
      if (c === seen) return;
      seen = c;
      let mine: unknown;
      try {
        mine = text.trim() ? JSON.parse(text) : null;
      } catch {
        mine = undefined;
      }
      if (canonicalJson(mine) !== canonicalJson(v)) text = show(v);
    });
  });

  function parse() {
    wrong = problem;
    if (!problem) value = text.trim() ? JSON.parse(text) : null;
  }
</script>

<Field {field} errors={wrong ? [...errors, wrong] : errors} {readOnly} {compact}>
  {#snippet children(a)}
    <textarea {...a} class="mono" rows="6" spellcheck="false" autocapitalize="off" readonly={readOnly} bind:value={text} onblur={parse}></textarea>
  {/snippet}
</Field>
