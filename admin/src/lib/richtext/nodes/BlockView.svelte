<script lang="ts">
  import { nameAt } from "#lib/form/conditions.ts";
  import { listsHere } from "#lib/fields/props.ts";
  import { t } from "#lib/i18n/t.ts";
  import { blockLabel, resolveBlocks } from "#lib/schema/blocks.ts";
  import { session } from "#lib/session.svelte.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import NodeFields from "./NodeFields.svelte";
  import type { NodeViewProps } from "./view.svelte.ts";

  // A block node (D17): a framed form of the block's fields, drawn by the field registry, with
  // Move up, Move down and Remove.
  let { field, base, attrs, at, readOnly, set, remove, move, canMove }: NodeViewProps = $props();
  const lists = listsHere();
  const block = $derived(resolveBlocks(field, session.schemas, nameAt(base, lists())).find((b) => b.slug === attrs.blockType));
  const label = $derived(block ? blockLabel(block) : t("rows.unknownType", { type: String(attrs.blockType ?? "") }));
  const plain = () => $state.snapshot(attrs) as Record<string, unknown>;
</script>

<section class="node block" aria-label={label}>
  <div class="head">
    <span class="kind">{label}</span>
    {#if !readOnly}
      <span class="acts">
        <button type="button" data-act="up" aria-label={t("rows.moveUp", { row: label })} disabled={!canMove(-1)} onclick={() => move(-1)}><Icon name="up" /></button>
        <button type="button" data-act="down" aria-label={t("rows.moveDown", { row: label })} disabled={!canMove(1)} onclick={() => move(1)}><Icon name="down" /></button>
        <button type="button" data-act="remove" class="remove" aria-label={t("fields.remove", { label })} onclick={remove}><Icon name="close" /></button>
      </span>
    {/if}
  </div>
  {#if block?.fields.length}
    <div class="fields">
      <NodeFields fields={block.fields} value={attrs.fields} path="{base}.{at}.attrs.fields" {base} {readOnly} onchange={(f) => set({ ...plain(), fields: f })} />
    </div>
  {/if}
</section>
