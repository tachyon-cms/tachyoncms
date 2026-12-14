<script lang="ts" module>
  import "#lib/builder/text.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import DefaultValue, { CALLER, takesCaller, takesDefault } from "./DefaultValue.svelte";

  /** Whether Basics has anything for `f`: a row has no label, name or value; tabs only its tabs. */
  const hasBasics = (f: Field) => f.type !== "row";
</script>

<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { virtualLinks, worldWith } from "../linked.ts";
  import { inRows, levelOf } from "../moves.ts";
  import Advanced from "./Advanced.svelte";
  import Basics from "./Basics.svelte";
  import BlockTypes from "./BlockTypes.svelte";
  import Choices from "./Choices.svelte";
  import Display from "./Display.svelte";
  import JoinOptions from "./JoinOptions.svelte";
  import LinkOptions from "./LinkOptions.svelte";
  import { offersVirtual } from "./VirtualOptions.svelte";
  import RichTextOptions from "./RichTextOptions.svelte";
  import Rules, { hasRules } from "./Rules.svelte";
  import TabsOptions from "./TabsOptions.svelte";
  import { accountName } from "../types.ts";
  import { storedOf } from "./write.ts";

  // A field's settings (D8): the same sections in the same order for every kind, each left out
  // when it has nothing for this one.
  // `errorsId`: the row's client errors (D14), which a control at fault is described by.
  let { draft, field, list, errorsId }: { draft: Draft; field: Field; list: Field[]; errorsId?: string } = $props();
  const uid = $props.id();
  const b = builder();
  // What a save keeps for it, which some settings compare against (D8d).
  const stored = $derived(storedOf(draft, b, field));
  // The document's own level: not inside a group, a list or a shared block.
  const at = $derived(levelOf(draft.schema, list));
  const top = $derived(draft.schema.kind !== "block" && at === "");
  const caller = $derived(takesCaller(draft.schema, field, top));
  const link = $derived(field.type === "relationship" || field.type === "upload");
  // A virtual's choices are the field's it reads (D8c).
  const choices = $derived((field.type === "select" || field.type === "radio") && typeof field.virtual !== "string");
  // Value from linked content, while there's a link here to read through.
  const virtual = $derived(
    !accountName(draft.schema, list, field) &&
    offersVirtual(field, inRows(draft.schema, list)) &&
      (typeof field.virtual === "string" || virtualLinks(draft.schema, worldWith(b.world, draft.schema), field).some((l) => l.readable.length)),
  );
  const access = $derived(Object.keys((field.access ?? {}) as object).length > 0);
  const sections = $derived(
    [
      hasBasics(field) && { id: "basics", title: t("builder.settings.basics") },
      hasRules(field, top) && { id: "rules", title: t("builder.settings.rules") },
      (takesDefault(field) || caller) && { id: "default", title: t("builder.settings.default") },
      { id: "display", title: t("builder.settings.display") },
      // Default value shows a creator field's rules, so they aren't shown twice.
      (virtual || (access && !(caller && field.default === CALLER))) && { id: "advanced", title: t("builder.settings.advanced") },
    ].filter((s) => !!s),
  );
</script>

{#each sections as s (s.id)}
  <div class="section">
    <h2 id="{uid}-{s.id}">{s.title}</h2>
    <div>
      {#if s.id === "basics"}
        <Basics {draft} {field} fixedType={accountName(draft.schema, list, field)} />
        {#if choices}
          <!-- A select retyped to radio (or back) keeps its stored values. -->
          <Choices
            options={field.options}
            stored={stored?.options}
            errorId={errorsId && b.rulesOf(field).includes("options") ? errorsId : undefined}
            onchange={(o) => draft.set(field, "options", o)}
          />
        {/if}
        {#if link}<LinkOptions {draft} {field} {stored} part="main" />{/if}
        {#if field.type === "join"}<JoinOptions {draft} {field} part="main" />{/if}
        {#if field.type === "blocks"}<BlockTypes {draft} {field} {stored} legend={t("builder.settings.blockTypes")} />{/if}
        {#if field.type === "richText"}<RichTextOptions {draft} {field} {stored} />{/if}
        {#if field.type === "tabs"}<TabsOptions {draft} {field} {list} />{/if}
      {:else if s.id === "rules"}
        {#if link}<LinkOptions {draft} {field} {stored} part="rules" />{/if}
        {#if field.type === "join"}<JoinOptions {draft} {field} part="rules" />{/if}
        <Rules {draft} {field} {top} {stored} />
      {:else if s.id === "default"}
        <DefaultValue {draft} {field} {stored} {caller} heading="{uid}-{s.id}" />
      {:else if s.id === "display"}
        <Display {draft} {field} {top} {at} {stored} />
      {:else}
        <Advanced {draft} {field} {virtual} />
      {/if}
    </div>
  </div>
{/each}

<style>
  /* As the Settings tab lays out (D9), which uses these too: the section's name on the left,
     its controls beside it. */
  :global(.section) {
    display: grid;
    grid-template-columns: 9rem minmax(0, 1fr);
    gap: 0.5rem 1.5rem;
    padding: 0.875rem 0;
  }
  :global(.section + .section) {
    border-top: 1px solid var(--c-line);
  }
  :global(.section > h2) {
    margin: 0;
    padding-top: 0.125rem;
    color: var(--c-muted);
    font-size: 0.875rem;
    font-weight: 600;
  }
  :global(.section > div) {
    display: grid;
    /* Not as wide as its widest control: Firefox and Safari size an input's track by its
       `size`, which pushed the page past 320 px. */
    grid-template-columns: minmax(0, 1fr);
    gap: 0.75rem;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  /* Only the section's own controls: step 1's editors in Default value keep their look. */
  :global(.section > div > label) {
    margin: 0;
  }
  :global(.section > div > label > :is(input, select)) {
    display: block;
    max-width: 32rem;
  }
  /* The Settings tab's: a sentence with controls in it ("Keep the last [100] versions…"), and
     a checklist of fields. */
  :global(.sentence) {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.5rem;
    align-items: center;
  }
  :global(.sentence label) {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    margin: 0;
    font-weight: 400;
  }
  :global(.sentence input),
  :global(.sentence select) {
    width: auto;
    max-width: 100%;
  }
  :global(.sentence input[type="checkbox"]) {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
  }
  :global(.sentence.sub) {
    padding-left: 1.625rem;
  }
  :global(ul.ticks) {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 1.25rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  :global(ul.ticks li) {
    display: flex;
    align-items: center;
  }
  @media (width < 600px) {
    :global(.section) {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
