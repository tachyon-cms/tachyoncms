<script lang="ts">
  import { untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import Field from "./Field.svelte";
  import { reportInvalid } from "./invalid.svelte.ts";
  import { parseNumber, type FieldProps } from "./props.ts";

  // Stored `[longitude, latitude]`, as the server takes it; no map (R12).
  let { field, path, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const axes = [
    { key: "lng", label: t("fields.point.lng"), min: -180, max: 180 },
    { key: "lat", label: t("fields.point.lat"), min: -90, max: 90 },
  ] as const;
  const show = (v: unknown, i: number) => (Array.isArray(v) && typeof v[i] === "number" ? String(v[i]) : "");
  let text = $state({ lng: show(value, 0), lat: show(value, 1) });
  let wrong = $state<Record<string, string>>({});
  let pairEl = $state<HTMLElement>();

  const read = (s: string, a: (typeof axes)[number]) => {
    const n = parseNumber(s);
    return n !== null && n >= a.min && n <= a.max ? n : null;
  };
  const why = (s: string, a: (typeof axes)[number]): string | undefined => {
    // One axis without the other is no point, and leaves the value as it was.
    if (!s.trim()) return axes.some((o) => text[o.key].trim()) ? t("check.required") : undefined;
    const n = parseNumber(s);
    if (n === null) return t("check.number");
    if (n < a.min) return t("check.min", { min: a.min });
    if (n > a.max) return t("check.max", { max: a.max });
  };

  // The first axis that can't be saved as typed, for the form's error summary.
  const problem = $derived.by(() => {
    for (const a of axes) {
      const m = why(text[a.key], a);
      if (m) return t("fields.point.error", { axis: a.label, message: m });
    }
    return "";
  });
  // A read-only field isn't saved, so what it shows never blocks a save.
  reportInvalid(() => path, () => (readOnly ? "" : problem));
  let seen = canonicalJson(value);

  // A new value from outside replaces what's shown, unless it's what's typed. A save hands back
  // a new copy of the same value, which leaves even an unreadable entry be.
  $effect(() => {
    const v = value;
    const c = canonicalJson(v);
    untrack(() => {
      if (c === seen) return;
      seen = c;
      const [x, y] = [read(text.lng, axes[0]), read(text.lat, axes[1])];
      if (!(Array.isArray(v) && v[0] === x && v[1] === y) && !(v == null && !text.lng.trim() && !text.lat.trim()))
        text = { lng: show(v, 0), lat: show(v, 1) };
    });
  });

  function input() {
    const [x, y] = [read(text.lng, axes[0]), read(text.lat, axes[1])];
    if (x !== null && y !== null) value = [x, y];
    else if (!text.lng.trim() && !text.lat.trim()) value = null;
  }

</script>

<!-- Each axis's own problem reads with the axis's name, so it goes under the pair as is. -->
<Field {field} {errors} {readOnly} {compact} layout="fieldset">
  {#snippet children(a)}
    <!-- Leaving the pair, not just one axis, names an axis left empty. -->
    <div
      class="pair"
      bind:this={pairEl}
      onfocusout={(e) => {
        if (readOnly) return;
        if (!pairEl?.contains(e.relatedTarget as Node)) for (const x of axes) wrong[x.key] = why(text[x.key], x) ?? "";
      }}
    >
      {#each axes as axis (axis.key)}
        <span>
          <label for="{a.id}-{axis.key}">{axis.label}</label>
          <input
            id="{a.id}-{axis.key}"
            aria-readonly={a["aria-readonly"]}
            aria-invalid={wrong[axis.key] ? "true" : undefined}
            aria-describedby={wrong[axis.key] ? `${a.id}-${axis.key}-err` : undefined}
            type="text"
            inputmode="decimal"
            readonly={readOnly}
            bind:value={text[axis.key]}
            oninput={input}
            onblur={() => {
              if (readOnly) return;
              wrong[axis.key] = why(text[axis.key], axis) ?? "";
            }}
          />
        </span>
      {/each}
    </div>
    {#each axes as axis (axis.key)}
      {#if wrong[axis.key]}
        <p id="{a.id}-{axis.key}-err" class="field-error">{t("fields.point.error", { axis: axis.label, message: wrong[axis.key] })}</p>
      {/if}
    {/each}
  {/snippet}
</Field>

<style>
  .pair {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr));
    gap: 0.5rem;
  }
  .pair label {
    font-weight: 400;
    font-size: 0.875rem;
    color: var(--c-muted);
  }
</style>
