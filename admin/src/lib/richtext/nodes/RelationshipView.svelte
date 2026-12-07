<script lang="ts">
  import Relationship from "#lib/fields/Relationship.svelte";
  import { targetsOf } from "#lib/fields/relationship.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Field } from "#lib/session.svelte.ts";
  import type { NodeViewProps } from "./view.svelte.ts";

  // A relationship node (D17): the linked document by its title, Remove, and a search to
  // change it, as a relationship field draws one link.
  let { field, base, attrs, at, readOnly, set, remove }: NodeViewProps = $props();
  const own = $derived<Field>({ name: "relationship", type: "relationship", label: t("richtext.node.relationship"), relationTo: targetsOf(field) });
  const value = $derived(typeof attrs.relationTo === "string" && typeof attrs.value === "string" ? { relationTo: attrs.relationTo, value: attrs.value } : null);
</script>

<div class="node">
  <Relationship
    field={own}
    path="{base}.{at}.attrs"
    bind:value={() => value, (v) => (v ? set({ ...(v as object) }) : remove())}
    {readOnly}
    errors={[]}
    access={{ create: true, update: true }}
  />
</div>
