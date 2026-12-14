<script lang="ts" module>
  import "#lib/builder/text.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { canBeVirtual } from "../linked.ts";

  /** Whether Value from linked content is offered for `f`: one stored value of a kind a virtual
   * can hold, outside lists (D8c), or a virtual already. */
  export const offersVirtual = (f: Field, inList: boolean) => typeof f.virtual === "string" || (!inList && canBeVirtual(f));
</script>

<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import { builder } from "../context.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { virtualLinks, worldWith } from "../linked.ts";
  import Check from "./Check.svelte";

  // Value from linked content (D8c): the link field here (through groups), then a field there.
  // Choosing one takes its kind and options (a select's choices too) and drops what only a
  // stored field has; off, it's a stored field again, starting empty.
  let { draft, field }: { draft: Draft; field: Field } = $props();
  const b = builder();
  const links = $derived(virtualLinks(draft.schema, worldWith(b.world, draft.schema), field).filter((l) => l.readable.length));
  const on = $derived(typeof field.virtual === "string");
  const [linkPath, readPath] = $derived.by(() => {
    const v = String(field.virtual ?? "");
    const link = links.find((l) => v.startsWith(`${l.path}.`));
    return link ? [link.path, v.slice(link.path.length + 1)] : ["", ""];
  });
  const link = $derived(links.find((l) => l.path === linkPath));

  // The options each kind a virtual can hold may carry, which go when it takes another's.
  const KIND = ["minLength", "maxLength", "hasMany", "minRows", "maxRows", "min", "max", "integer", "options", "multiple", "language", "dateOnly"];
  function read(path: string, there: string) {
    const g = links.find((l) => l.path === path)?.readable.find(([p]) => p === there)?.[1];
    if (!g) return;
    const type = g.type === "checkbox" ? "boolean" : g.type;
    for (const k of [...KIND, "required", "unique", "filterable", "default"]) draft.set(field, k, undefined);
    draft.set(field, "type", type);
    if (g.options) draft.set(field, "options", $state.snapshot(g.options));
    if (g.dateOnly === true) draft.set(field, "dateOnly", true);
    if (typeof g.language === "string") draft.set(field, "language", g.language);
    draft.set(field, "virtual", `${path}.${there}`);
  }
  function toggle(yes: boolean) {
    if (!yes) return draft.set(field, "virtual", undefined);
    const first = links[0];
    if (first) read(first.path, first.readable[0][0]);
  }
</script>

{#if on || links.length}
  <Check label={t("builder.settings.virtual")} checked={on} onchange={toggle} />
  {#if on}
    <div class="pick">
      <label class="line">
        <span>{t("builder.add.virtualLink")}</span>
        <select value={linkPath} onchange={(e) => read(e.currentTarget.value, links.find((l) => l.path === e.currentTarget.value)!.readable[0][0])}>
          {#if !link}<option value="">{String(field.virtual)}</option>{/if}
          {#each links as l (l.path)}<option value={l.path}>{fieldLabel(l.field)}</option>{/each}
        </select>
      </label>
      {#if link}
        <label class="line">
          <span>{t("builder.add.virtualField")}</span>
          <select value={readPath} onchange={(e) => read(link.path, e.currentTarget.value)}>
            {#if !link.readable.some(([p]) => p === readPath)}<option value={readPath}>{readPath}</option>{/if}
            {#each link.readable as [p, g] (p)}<option value={p}>{fieldLabel(g)}</option>{/each}
          </select>
        </label>
      {/if}
    </div>
  {/if}
{/if}

<style>
  .pick {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: end;
    margin-left: 1.625rem;
  }
  .line {
    display: grid;
    gap: 0.25rem;
    margin: 0;
  }
  .line span {
    font-weight: 600;
  }
  select {
    width: auto;
    min-width: 8rem;
    max-width: 100%;
  }
</style>
