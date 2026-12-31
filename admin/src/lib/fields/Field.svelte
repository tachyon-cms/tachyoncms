<script lang="ts" module>
  /** What the control in a field gets: its id, and what describes it. */
  export type Attrs = {
    id: string;
    "aria-describedby"?: string;
    "aria-invalid"?: "true";
    "aria-readonly"?: "true";
  };
</script>

<script lang="ts">
  import { sizeOf } from "#lib/schema/width.ts";
  import type { Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { adminOf } from "./props.ts";

  // The frame every editor sits in (D14): the label with "(required)", the description and the
  // errors under the control, all tied to it by `aria-describedby`. A `fieldset` frame names a
  // group of controls by its legend; `inline` puts the label after the control (a checkbox).
  let {
    field,
    errors = [],
    readOnly = false,
    compact = false,
    layout = "label",
    role,
    optional = false,
    note,
    children,
    after,
  }: {
    field: Field;
    errors?: string[];
    readOnly?: boolean;
    compact?: boolean;
    layout?: "label" | "fieldset" | "inline";
    /** A fieldset of radios is a `radiogroup`, which can say it's read-only. */
    role?: "radiogroup";
    /** Says "(optional)" beside the label, where a form mostly needs filling. */
    optional?: boolean;
    /** A line under the control, such as a counter or a hint. */
    note?: string;
    children: Snippet<[Attrs]>;
    /** Beside the control, such as a link. */
    after?: Snippet;
  } = $props();
  const id = $props.id();
  const admin = $derived(adminOf(field));
  const label = $derived(fieldLabel(field));
  const description = $derived(compact ? undefined : admin.description);
  const describedby = $derived(
    [description && `${id}-desc`, note && `${id}-note`, errors.length && `${id}-err`].filter(Boolean).join(" ") || undefined,
  );
  const described = $derived({
    "aria-describedby": describedby,
    "aria-invalid": errors.length ? ("true" as const) : undefined,
  });
  const ro = $derived(readOnly ? ("true" as const) : undefined);
  // In a fieldset the group carries the description; each control inside has its own label,
  // and says it's read-only unless the group can.
  const attrs = $derived<Attrs>(
    layout === "fieldset" ? { id, "aria-readonly": role ? undefined : ro } : { id, ...described, "aria-readonly": ro },
  );
</script>

{#snippet name()}
  {label}{#if field.required}&nbsp;<span class="required">{t("fields.required")}</span>{:else if optional}&nbsp;<span class="required"
      >{t("fields.optional")}</span
    >{/if}
{/snippet}

{#snippet under()}
  {#if note}<p id="{id}-note" class="hint">{note}</p>{/if}
  {#if description}<p id="{id}-desc" class="hint">{description}</p>{/if}
  {#if errors.length}
    <div id="{id}-err">
      {#each [...new Set(errors)] as message (message)}<p class="field-error">{t("fields.error", { label, message })}</p>{/each}
    </div>
  {/if}
{/snippet}

<div class="field" class:compact style:max-width={sizeOf(admin.width)}>
  {#if layout === "fieldset"}
    <fieldset {...described} {role} aria-readonly={role ? ro : undefined}>
      <legend class:vh={compact}>{@render name()}</legend>
      {@render children(attrs)}
      {@render after?.()}
    </fieldset>
  {:else if layout === "inline"}
    <div class="inline">
      {@render children(attrs)}
      <label for={id} class:vh={compact}>{@render name()}</label>
    </div>
  {:else}
    <label id="{id}-label" for={id} class:vh={compact}>{@render name()}</label>
    <div class="control">
      {@render children(attrs)}
      {@render after?.()}
    </div>
  {/if}
  {@render under()}
</div>

<style>
  .field {
    margin: 0 0 1.25rem;
    min-width: 0;
  }
  .compact {
    margin: 0;
  }
  label,
  legend {
    display: block;
    margin: 0 0 0.25rem;
    padding: 0;
    font-weight: 600;
    /* A label that's one long word breaks rather than widening the form. */
    overflow-wrap: anywhere;
  }
  .required {
    font-weight: 400;
    color: var(--c-muted);
  }
  fieldset {
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  .control {
    display: flex;
    gap: 0.5rem;
    align-items: center;
  }
  .inline {
    display: flex;
    gap: 0.5rem;
    align-items: center;
  }
  .inline label {
    margin: 0;
  }
  /* A checkbox is small; the label beside it is part of the target. */
  .inline :global(input[type="checkbox"]) {
    width: 1.5rem;
    height: 1.5rem;
    margin: 0;
  }
  /* Every text-like control fills the column. */
  .field :global(:is(input:not([type="checkbox"], [type="radio"]), select, textarea)) {
    box-sizing: border-box;
    width: 100%;
    min-height: 2.5rem;
    padding: 0.5rem 0.625rem;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    background: var(--c-surface);
    color: var(--c-text);
    font: inherit;
  }
  .field :global(textarea) {
    min-height: 5rem;
    resize: vertical;
  }
  .field :global(textarea.mono) {
    font-family: var(--font-mono);
    font-size: 0.875rem;
  }
  .field :global([aria-invalid="true"]) {
    border-color: var(--c-danger);
  }
  .field :global([aria-readonly="true"]:is(input, textarea)) {
    background: var(--c-bg);
  }
</style>
