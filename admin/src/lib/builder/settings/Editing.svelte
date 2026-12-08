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

  // What's typed, shown while it doesn't read, is empty, or still matches what's stored; a
  // value from elsewhere (an undo) replaces it. Nothing typed yet: `null`.
  let seconds = $state<string | null>(null);
  let kept = $state<string | null>(null);
  const secondsText = $derived.by(() => {
    const n = seconds === null ? null : parseNumber(seconds);
    const typed = seconds !== null && (!seconds.trim() || n === null || Math.round(n * 1000) === interval);
    return typed ? (seconds as string) : interval === undefined ? "" : String(interval / 1000);
  });
  const keptText = $derived.by(() => {
    const n = kept === null ? null : count(kept);
    return kept !== null && (n === null || n === undefined || n === keep) ? kept : String(keep);
  });
  const badSeconds = $derived(!!secondsText.trim() && parseNumber(secondsText) === null);
  const badKept = $derived(count(keptText) === null);
  const autosaveErrors = $derived(errorsAt("versions.drafts.autosave"));
  const draftErrors = $derived(errorsAt(null, "statusReferrers"));
  // Each sentence either side of its control. The checkbox is named by the whole sentence with
  // the value in it, the control with a gap there: `aria-labelledby` over the parts crashes
  // Firefox under axe.
  const autosave = $derived(t("builder.settings.autosave", { n: "\u0000" }).split("\u0000"));
  const versions = $derived(t("builder.settings.keepVersions", { n: "\u0000", singular }).split("\u0000"));
  const gap = t("builder.settings.gap");
  const DRAFTS = "setting-versions.drafts";
  const SECONDS = "setting-versions.drafts.autosave.interval";
  const KEEP = "setting-versions.maxVersions";
</script>

<Check
  id={DRAFTS}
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
        aria-label={t("builder.settings.autosave", { n: secondsText || gap })}
        checked={interval !== undefined}
        onchange={(e) => write({ drafts: e.currentTarget.checked ? { autosave: { interval: 2000 } } : true })}
      />{autosave[0]}</label
    >
    <input
      id={SECONDS}
      type="text"
      size="4"
      inputmode="decimal"
      aria-label={t("builder.settings.autosave", { n: gap })}
      disabled={interval === undefined}
      value={secondsText}
      aria-invalid={badSeconds || autosaveErrors.length ? "true" : undefined}
      aria-describedby={badSeconds || autosaveErrors.length ? `${uid}-seconds` : undefined}
      onblur={() => !seconds?.trim() && (seconds = null)}
      oninput={(e) => {
        seconds = e.currentTarget.value;
        const n = seconds.trim() ? parseNumber(seconds) : null;
        if (n !== null) write({ drafts: { autosave: { interval: Math.round(n * 1000) } } });
      }}
    />
    <span>{autosave[1]}</span>
  </div>
  {#if badSeconds || autosaveErrors.length}
    <p class="field-error" id="{uid}-seconds">{badSeconds ? t("check.number") : autosaveErrors.join(" ")}</p>
  {/if}
{/if}
<div class="sentence">
  <label
    ><input
      type="checkbox"
      aria-label={t("builder.settings.keepVersions", { n: keptText || gap, singular })}
      checked={!!v}
      disabled={drafts !== false}
      aria-describedby={drafts !== false ? DRAFTS : undefined}
      onchange={(e) => write(e.currentTarget.checked ? { drafts: false, maxVersions: 100 } : undefined)}
    />{versions[0]}</label
  >
  <input
    id={KEEP}
    type="text"
    size="4"
    inputmode="numeric"
    aria-label={t("builder.settings.keepVersions", { n: gap, singular })}
    disabled={!v}
    value={keptText}
    aria-invalid={badKept ? "true" : undefined}
    aria-describedby={badKept ? `${uid}-kept` : undefined}
    onblur={() => !kept?.trim() && (kept = null)}
    oninput={(e) => {
      kept = e.currentTarget.value;
      const n = count(kept);
      if (typeof n === "number") write({ maxVersions: n });
    }}
  />
  <span>{versions[1]}</span>
</div>
{#if badKept}<p class="field-error" id="{uid}-kept">{t("check.integer")}</p>{/if}
