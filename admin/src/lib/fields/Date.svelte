<script lang="ts">
  import { untrack } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { browserZone, fromUtc, toUtc } from "./dates.ts";
  import Field from "./Field.svelte";
  import type { FieldProps } from "./props.ts";

  // `dateOnly`: one date input, the `YYYY-MM-DD` string as is. Otherwise a date and a time in
  // the browser's zone, named beside them, stored as UTC (D14).
  let {
    field,
    value = $bindable(),
    readOnly,
    errors,
    compact,
    timeZone = browserZone(),
    incomplete = $bindable(false),
    filled = $bindable(false),
    optional = false,
  }: FieldProps & {
    timeZone?: string;
    /** A time typed without a date, which leaves the value empty. */
    incomplete?: boolean;
    /** Both the date and the time typed, so the instant is the one meant. */
    filled?: boolean;
    optional?: boolean;
  } = $props();
  let date = $state("");
  let time = $state("");
  const instant = (d: string, tm: string) => (d ? toUtc(d, tm || "00:00", timeZone) : null);

  // A value from outside is shown, unless it's the instant already typed (the server writes
  // it its own way).
  $effect(() => {
    const v = typeof value === "string" && !field.dateOnly ? value : null;
    untrack(() => {
      const mine = instant(date, time);
      if ((mine && Date.parse(mine)) !== (v && Date.parse(v))) ({ date, time } = v ? fromUtc(v, timeZone) : { date: "", time: "" });
      filled = !!(date && time);
    });
  });

  function emit() {
    value = instant(date, time);
    incomplete = !date && !!time;
    filled = !!date && !!time;
  }
</script>

{#if field.dateOnly}
  <Field {field} {errors} {readOnly} {compact}>
    {#snippet children(a)}
      <!-- ARIA doesn't allow aria-readonly on a date input; the native attribute says it. -->
      <input
        {...a}
        aria-readonly={undefined}
        type="date"
        readonly={readOnly}
        value={typeof value === "string" ? value : ""}
        oninput={(e) => (value = e.currentTarget.value || null)}
      />
    {/snippet}
  </Field>
{:else}
  <Field {field} {errors} {readOnly} {compact} {optional} layout="fieldset">
    {#snippet children(a)}
      <div class="pair">
        <span>
          <label for="{a.id}-date">{t("fields.date.date")}</label>
          <input id="{a.id}-date" type="date" readonly={readOnly} bind:value={date} oninput={emit} />
        </span>
        <span>
          <label for="{a.id}-time">{t("fields.date.time")}</label>
          <input id="{a.id}-time" type="time" readonly={readOnly} bind:value={time} oninput={emit} />
        </span>
        <span class="zone">{timeZone}</span>
      </div>
    {/snippet}
  </Field>
{/if}

<style>
  .pair {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: end;
  }
  .pair label {
    font-weight: 400;
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  .zone {
    padding-bottom: 0.5rem;
    color: var(--c-muted);
  }
</style>
