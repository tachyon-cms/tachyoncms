<script lang="ts">
  import Relationship from "#lib/fields/Relationship.svelte";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import NodeFields from "./NodeFields.svelte";
  import type { NodeViewProps } from "./view.svelte.ts";

  // An upload node (D17): the file, with its thumbnail, Remove and the library to change it,
  // as an upload field draws one; the fields the collection's nodes carry below, in a small form.
  let { field, base, attrs, at, readOnly, set, remove }: NodeViewProps = $props();
  const slug = $derived(typeof attrs.relationTo === "string" ? attrs.relationTo : "");
  const own = $derived<Field>({ name: "upload", type: "upload", label: t("richtext.node.upload"), relationTo: slug, displayPreview: true });
  const fields = $derived(((field.upload as { collections?: Record<string, { fields?: Field[] }> } | undefined)?.collections?.[slug]?.fields ?? []) as Field[]);
  const plain = () => $state.snapshot(attrs) as Record<string, unknown>;
</script>

<div class="node">
  <Relationship
    field={own}
    path="{base}.{at}.attrs"
    bind:value={() => attrs.value ?? null, (v) => (typeof v === "string" ? set({ ...plain(), value: v }) : remove())}
    {readOnly}
    errors={[]}
    access={{ create: true, update: true }}
  />
  {#if fields.length}
    <div class="fields">
      <NodeFields {fields} value={attrs.fields} path="{base}.{at}.attrs.fields" {base} {readOnly} onchange={(f) => set({ ...plain(), fields: f })} />
    </div>
  {/if}
</div>
