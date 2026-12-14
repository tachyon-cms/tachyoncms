<script lang="ts">
  import "#lib/builder/text.ts";
  import { t } from "#lib/i18n/t.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { fieldLabel, humanise } from "#lib/schema/labels.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "../options/Check.svelte";

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

  // When linked (D9): `defaultPopulate` as `{field: true}` for each ticked top-level field, none
  // ticked removing it. A stored selection deeper than that is kept as it is and named. One that
  // leaves fields out (any `false`) reads the other way round, so it's shown, not edited.
  let { draft, errors }: { draft: Draft; errors: string[] } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const chosen = $derived((s.defaultPopulate ?? {}) as Obj);
  const top = $derived(dataFields(s.fields).filter((f) => !!f.name));
  const label = (name: string) => fieldLabel(top.find((f) => f.name === name) ?? { name: humanise(name) });
  const excludes = (m: Obj): boolean => Object.values(m).some((v) => v === false || v === "false" || (isObj(v) && excludes(v)));
  // Refused as stored, it stays editable: a tick or untick writes a clean selection instead.
  const readOnly = $derived(excludes(chosen) && !errors.length);
  const custom = $derived(Object.keys(chosen).filter((k) => isObj(chosen[k])));
  // The fields, then names it holds that are no field now, so they can be taken off.
  const names = $derived(
    [...top.map((f) => f.name as string), ...Object.keys(chosen)].filter((n, i, all) => !custom.includes(n) && all.indexOf(n) === i),
  );

  function tickName(name: string, on: boolean) {
    // A refused selection is rebuilt from what's ticked that's a field here, each `true`.
    const next = errors.length
      ? Object.fromEntries(names.filter((n) => (n === name ? on : chosen[n] === true || chosen[n] === "true") && top.some((f) => f.name === n)).map((n) => [n, true]))
      : { ...chosen };
    if (on) next[name] = true;
    else delete next[name];
    draft.set(s, "defaultPopulate", Object.keys(next).length ? next : undefined);
  }
</script>

<fieldset
  class="plain"
  id="setting-defaultPopulate"
  tabindex="-1"
  aria-describedby={errors.length ? `${uid}-why` : undefined}
>
  <legend>{t("builder.settings.populates")}</legend>
  <ul class="ticks">
    {#each names as name (name)}
      <li>
        <Check
          label={label(name)}
          value={name}
          checked={readOnly ? chosen[name] !== false && chosen[name] !== "false" : chosen[name] === true || chosen[name] === "true"}
          disabled={readOnly}
          onchange={(on) => tickName(name, on)}
        />
      </li>
    {/each}
  </ul>
</fieldset>
{#if custom.length}<p class="hint">{t("builder.settings.customSelection", { fields: custom.map(label).join(t("builder.settings.listSep")) })}</p>{/if}
{#if errors.length}<p class="field-error" id="{uid}-why">{errors.join(" ")}</p>{/if}
