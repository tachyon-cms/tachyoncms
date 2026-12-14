<script lang="ts">
  import "#lib/builder/text.ts";
  import { SvelteMap } from "svelte/reactivity";
  import { editorFor } from "#lib/fields/registry.ts";
  import { conditionOf, type Condition } from "#lib/form/conditions.ts";
  import type { LinkCache } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { editorField, fromEditor, toEditor } from "#lib/list/filters.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import { conditionTargets } from "../condition-targets.ts";
  import type { Draft } from "../draft.svelte.ts";
  import { setAdmin } from "./write.ts";

  // Show only when… (D8b): one condition, as the server stores one: [field] [is] [value]. The
  // value is typed in the target's own editor, compact. A stored target no longer offered stays
  // picked, and the row says what's wrong until it's changed.
  let { draft, field, at }: { draft: Draft; field: Field; at: string } = $props();
  const uid = $props.id();
  type Op = "equals" | "notEquals" | "in" | "exists" | "empty";
  const WORDS: Record<Op, string> = {
    equals: t("builder.condition.equals"),
    notEquals: t("builder.condition.notEquals"),
    in: t("builder.condition.in"),
    exists: t("builder.condition.exists"),
    empty: t("builder.condition.empty"),
  };
  const targets = $derived(conditionTargets(draft.schema, field, at));
  const c = $derived(conditionOf(field));
  const target = $derived(targets.find((x) => x.path === c?.field));
  const stored = $derived<Op | undefined>(
    !c ? undefined : "equals" in c ? "equals" : "notEquals" in c ? "notEquals" : "in" in c ? "in" : c.exists === false ? "empty" : "exists",
  );
  // A test picked that needs a value, while nothing's typed: the stored condition stays "has a
  // value" until there is one, so `equals: null` is never written by accident.
  let waiting = $state<{ field: string; op: Op }>();
  const op = $derived(waiting && stored === "exists" && waiting.field === c?.field ? waiting.op : stored);
  const ops = $derived(target ? target.ops.flatMap((o): Op[] => (o === "exists" ? ["exists", "empty"] : [o])) : []);
  const value = $derived(c && op && op !== "exists" && op !== "empty" ? (c as Record<string, unknown>)[op] : undefined);

  function write(next: Condition | undefined) {
    waiting = undefined;
    setAdmin(draft, field, "condition", next);
  }
  // A new target starts at "has a value", which needs nothing typed.
  const pickTarget = (path: string) => write(path ? { field: path, exists: true } : undefined);
  function pickOp(next: Op) {
    if (!c) return;
    // What's typed carries over: one value into a list of one, a list's first out of it.
    const one = Array.isArray(value) && op === "in" ? (value[0] ?? null) : (value ?? null);
    const list = Array.isArray(value) ? value : one === null ? [] : [one];
    if (next === "exists" || next === "empty") write({ field: c.field, exists: next === "exists" });
    else if (next === "in" ? !list.length : one === null) wait(c.field, next);
    else write({ field: c.field, [next]: next === "in" ? list : one });
  }
  function wait(path: string, next: Op) {
    if (stored !== "exists") setAdmin(draft, field, "condition", { field: path, exists: true });
    waiting = { field: path, op: next };
  }

  // The filters' value editors, which already turn Yes / No and links into a value and back.
  const links: LinkCache = new SvelteMap();
  const filterOp = $derived(op === "in" ? "in" : op === "notEquals" ? "not_equals" : "equals");
  const shown = $derived.by((): Field | undefined => {
    if (!target || !op || op === "exists" || op === "empty") return undefined;
    const f = editorField(target.field, filterOp);
    // Text and numbers hold several as chips, for "is one of".
    return (f.type === "text" || f.type === "number") && op === "in" ? { ...f, hasMany: true } : f;
  });
  const Editor = $derived(shown && editorFor(shown));
  const get = () => (target ? toEditor(target.field, filterOp, value, links) : null);
  function put(v: unknown) {
    if (!c || !target || !op) return;
    const out = fromEditor(target.field, filterOp, v);
    // Emptied, it goes back to waiting for a value.
    if (out == null || (Array.isArray(out) && !out.length)) wait(c.field, op);
    else write({ field: c.field, [op]: out });
  }
</script>

<div class="condition" role="group" aria-labelledby="{uid}-label">
  <span id="{uid}-label" class="name">{t("builder.settings.condition")}</span>
  <div class="line">
    <select aria-label={t("filters.field")} value={c?.field ?? ""} onchange={(e) => pickTarget(e.currentTarget.value)}>
      <option value=""></option>
      {#if c && !target}<option value={c.field}>{c.field}</option>{/if}
      {#each targets as x (x.path)}<option value={x.path}>{x.label}</option>{/each}
    </select>
    {#if target && op}
      <select aria-label={t("filters.condition")} value={op} onchange={(e) => pickOp(e.currentTarget.value as Op)}>
        {#each ops as o (o)}<option value={o}>{WORDS[o]}</option>{/each}
      </select>
    {/if}
    {#if Editor && shown}
      <!-- A new target or operator gives a new editor, which keeps nothing typed for the old one. -->
      {#key `${c?.field}/${op}`}
        <div class="value">
          <Editor field={shown} path="condition" bind:value={get, put} readOnly={false} errors={[]} access={{ create: true, update: true }} compact />
        </div>
      {/key}
    {/if}
  </div>
</div>

<style>
  .condition {
    display: grid;
    /* Not as wide as the longest field label among the choices: that widened the whole row. */
    grid-template-columns: minmax(0, 1fr);
    gap: 0.25rem;
  }
  .name {
    font-weight: 600;
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: start;
  }
  /* One line where it fits, as the server stores it: field, test, value. */
  select {
    width: auto;
    max-width: 100%;
  }
  .value {
    flex: 1 1 12rem;
    min-width: 0;
    max-width: 24rem;
  }
  .value > :global(:first-child) {
    margin-block: 0;
  }
</style>
