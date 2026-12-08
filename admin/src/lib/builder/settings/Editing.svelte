<script lang="ts">
  import "#lib/builder/text.ts";
  import { parseNumber } from "#lib/fields/props.ts";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import type { Draft } from "../draft.svelte.ts";
  import Check from "../options/Check.svelte";
  import { count } from "../options/write.ts";
  import { inSentence } from "../types.ts";

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);

  // Editing (D9): drafts, autosave and the versions kept, written as the server stores
  // `versions` (both keys, `drafts` as false, true or {autosave}), so an undone edit reads clean.
  // Both off removes `versions`.
  let { draft, errorsAt }: { draft: Draft; errorsAt: (path: string | null, rule?: string) => string[] } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const v = $derived(isObj(s.versions) ? s.versions : s.versions === true ? { drafts: false, maxVersions: 100 } : undefined);
  const drafts = $derived(v?.drafts ?? false);
  const interval = $derived(isObj(drafts) && isObj(drafts.autosave) && typeof drafts.autosave.interval === "number" ? drafts.autosave.interval : undefined);
  const keep = $derived(typeof v?.maxVersions === "number" ? v.maxVersions : 100);
  const singular = $derived(inSentence(labelOf(s).singular));
  const write = (next: { drafts?: unknown; maxVersions?: number } | undefined) =>
    draft.set(s, "versions", next && { drafts: next.drafts ?? drafts, maxVersions: next.maxVersions ?? keep });

  // What's typed, shown while it doesn't read or still matches what's stored; a value from
  // elsewhere (an undo) replaces it.
  let seconds = $state("");
  let kept = $state("");
  const secondsText = $derived.by(() => {
    const n = parseNumber(seconds);
    return seconds && (n === null || Math.round(n * 1000) === interval) ? seconds : interval === undefined ? "" : String(interval / 1000);
  });
  const keptText = $derived.by(() => {
    const n = count(kept);
    return kept && (n === null || n === keep) ? kept : String(keep);
  });
  const badSeconds = $derived(!!secondsText.trim() && parseNumber(secondsText) === null);
  const badKept = $derived(count(keptText) === null);
  const autosaveErrors = $derived(errorsAt("versions.drafts.autosave"));
  const draftErrors = $derived(errorsAt(null, "statusReferrers"));
  // Each sentence either side of its control, and whole with a gap for the control's own name.
  const autosave = $derived(t("builder.settings.autosave", { n: "\u0000" }).split("\u0000"));
  const versions = $derived(t("builder.settings.keepVersions", { n: "\u0000", singular }).split("\u0000"));
  const autosaveGap = $derived(t("builder.settings.autosave", { n: "…" }));
  const versionsGap = $derived(t("builder.settings.keepVersions", { n: "…", singular }));
</script>

<Check
  label={t("builder.settings.drafts")}
  checked={drafts !== false}
  describedby={draftErrors.length ? `${uid}-drafts` : undefined}
  onchange={(on) => write({ drafts: on })}
/>
{#if draftErrors.length}<p class="field-error" id="{uid}-drafts">{draftErrors.join(" ")}</p>{/if}
{#if drafts !== false}
  <div class="sentence sub">
    <label
      ><input
        type="checkbox"
        aria-label={t("builder.settings.autosave", { n: secondsText || "…" })}
        checked={interval !== undefined}
        onchange={(e) => write({ drafts: e.currentTarget.checked ? { autosave: { interval: 2000 } } : true })}
      />{autosave[0]}</label
    >
    <input
      type="text"
      size="4"
      inputmode="decimal"
      aria-label={autosaveGap}
      disabled={interval === undefined}
      value={secondsText}
      aria-invalid={badSeconds || autosaveErrors.length ? "true" : undefined}
      aria-describedby={badSeconds || autosaveErrors.length ? `${uid}-seconds` : undefined}
      oninput={(e) => {
        seconds = e.currentTarget.value;
        const n = parseNumber(seconds);
        if (n !== null) write({ drafts: { autosave: { interval: Math.round(n * 1000) } } });
      }}
    />
    <span>{autosave[1]}</span>
  </div>
  {#if badSeconds || autosaveErrors.length}
    <p class="field-error" id="{uid}-seconds">
      {badSeconds ? t("fields.error", { label: autosaveGap, message: t("check.number") }) : autosaveErrors.join(" ")}
    </p>
  {/if}
{/if}
<div class="sentence">
  <label
    ><input
      type="checkbox"
      aria-label={t("builder.settings.keepVersions", { n: keptText, singular })}
      checked={!!v}
      disabled={drafts !== false}
      onchange={(e) => write(e.currentTarget.checked ? { drafts: false, maxVersions: 100 } : undefined)}
    />{versions[0]}</label
  >
  <input
    type="text"
    size="4"
    inputmode="numeric"
    aria-label={versionsGap}
    disabled={!v}
    value={keptText}
    aria-invalid={badKept ? "true" : undefined}
    aria-describedby={badKept ? `${uid}-kept` : undefined}
    oninput={(e) => {
      kept = e.currentTarget.value;
      const n = count(kept);
      if (n !== null) write({ maxVersions: n ?? 100 });
    }}
  />
  <span>{versions[1]}</span>
</div>
{#if badKept}<p class="field-error" id="{uid}-kept">{t("fields.error", { label: versionsGap, message: t("check.integer") })}</p>{/if}
