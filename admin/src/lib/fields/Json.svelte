<script lang="ts">
  import { untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import Field from "./Field.svelte";
  import type { FieldProps } from "./props.ts";

  // Edited as text and parsed when the box is left; what's sent is the parsed value.
  let { field, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const show = (v: unknown) => (v == null ? "" : JSON.stringify(v, null, 2));
  let text = $state(show(value));
  let wrong = $state("");

  // A new value from outside replaces the text, unless the text already says it.
  $effect(() => {
    const v = value;
    untrack(() => {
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
    wrong = "";
    if (!text.trim()) {
      value = null;
      return;
    }
    try {
      value = JSON.parse(text);
    } catch (e) {
      wrong = t("fields.json.invalid", { message: (e as Error).message });
    }
  }
</script>

<Field {field} errors={wrong ? [...errors, wrong] : errors} {readOnly} {compact}>
  {#snippet children(a)}
    <textarea {...a} class="mono" rows="6" spellcheck="false" autocapitalize="off" readonly={readOnly} bind:value={text} onblur={parse}></textarea>
  {/snippet}
</Field>
