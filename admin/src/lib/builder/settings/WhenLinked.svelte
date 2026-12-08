<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { fieldLabel, humanise } from "#lib/schema/labels.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "../options/Check.svelte";

  // When linked (D9): `defaultPopulate` as `{field: true}` for each ticked top-level field, none
  // ticked removing it. A stored selection deeper than that is kept as it is and named.
  let { draft }: { draft: Draft } = $props();
  const s = $derived(draft.schema);
  const chosen = $derived((s.defaultPopulate ?? {}) as Record<string, unknown>);
  const top = $derived(dataFields(s.fields).filter((f) => !!f.name));
  const label = (name: string) => fieldLabel(top.find((f) => f.name === name) ?? { name: humanise(name) });
  const custom = $derived(Object.keys(chosen).filter((k) => chosen[k] !== true));
  // The fields, then names it holds that are no field now, so they can be taken off.
  const names = $derived(
    [...top.map((f) => f.name as string), ...Object.keys(chosen)].filter((n, i, all) => !custom.includes(n) && all.indexOf(n) === i),
  );

  function tickName(name: string, on: boolean) {
    const next = { ...chosen };
    if (on) next[name] = true;
    else delete next[name];
    draft.set(s, "defaultPopulate", Object.keys(next).length ? next : undefined);
  }
</script>

<fieldset class="plain">
  <legend>{t("builder.settings.populates")}</legend>
  <ul class="checks">
    {#each names as name (name)}
      <li><Check label={label(name)} value={name} checked={chosen[name] === true} onchange={(on) => tickName(name, on)} /></li>
    {/each}
  </ul>
</fieldset>
{#if custom.length}<p class="hint">{t("builder.settings.customSelection", { fields: custom.map(label).join(", ") })}</p>{/if}
