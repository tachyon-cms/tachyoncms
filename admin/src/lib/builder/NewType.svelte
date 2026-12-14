<script lang="ts">
  import "./text.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
  import { freshSchema, slugOf, slugProblem, type Kind } from "./save.ts";

  // The names a new type starts from (D15). Nothing is sent: [Create and add fields] opens the
  // builder on a draft, which the review's POST creates.
  let { kind, world, onstart }: { kind: Kind; world: SchemaEntry[]; onstart: (schema: Schema) => void } = $props();
  const uid = $props.id();
  let plural = $state("");
  let singular = $state("");
  // Derived from the name until it's typed in itself.
  let typed = $state<string | null>(null);
  const one = $derived(kind === "global");
  const what = $derived(kind === "global" ? t("types.add.global") : kind === "block" ? t("types.add.block") : t("types.add.collection"));
  const slug = $derived(typed ?? slugOf(plural));
  // Said once there's a name or a typed slug: a disabled button always has its reason shown.
  const problem = $derived(plural.trim() || typed ? slugProblem(slug, world) : undefined);
  const ready = $derived(!!plural.trim() && (one || !!singular.trim()) && !!slug && !problem);

  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (!ready) return;
    const p = plural.trim();
    onstart(freshSchema(kind, { plural: p, singular: one ? p : singular.trim(), slug }));
  }
</script>

<p class="hint">{what}</p>
<form onsubmit={submit}>
  {#if one}
    <label for="{uid}-name">{t("builder.create.name")}</label>
    <input id="{uid}-name" type="text" bind:value={plural} />
  {:else}
    <label for="{uid}-plural">{t("builder.create.plural")}</label>
    <input id="{uid}-plural" type="text" bind:value={plural} />
    <label for="{uid}-singular">{t("builder.create.singular")}</label>
    <input id="{uid}-singular" type="text" bind:value={singular} />
  {/if}
  <label for="{uid}-slug">{t("builder.create.slug")}</label>
  <input
    id="{uid}-slug"
    type="text"
    spellcheck="false"
    autocapitalize="off"
    value={slug}
    aria-invalid={problem ? "true" : undefined}
    aria-describedby="{uid}-slug-hint{problem ? ` ${uid}-slug-error` : ''}"
    oninput={(e) => (typed = e.currentTarget.value || null)}
  />
  {#if problem}<p class="field-error" id="{uid}-slug-error">{problem}</p>{/if}
  <p class="hint" id="{uid}-slug-hint">{t("builder.create.slugHint")}</p>
  <button type="submit" class="primary" disabled={!ready} aria-describedby={problem ? `${uid}-slug-error` : undefined}>{t("builder.create.submit")}</button>
</form>

<style>
  form {
    max-width: 30rem;
  }
  button {
    margin-top: 1.5rem;
  }
  button:disabled {
    cursor: not-allowed;
    opacity: 0.55;
  }
</style>
