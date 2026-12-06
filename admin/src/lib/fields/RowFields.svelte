<script lang="ts">
  import { setContext } from "svelte";
  import type { Field } from "#lib/session.svelte.ts";
  import Fields from "./Fields.svelte";
  import { LISTS, listsHere } from "./props.ts";

  // One row of a list: its fields, with the row added to the lists conditions inside read from
  // (D13). A function, so a row that moves reads from where it is now.
  let { fields, value, path, name, readOnly }: { fields: Field[]; value: unknown; path: string; name: string; readOnly: boolean } = $props();
  const outer = listsHere();
  setContext(LISTS, () => [...outer(), { name, row: path }]);
</script>

<Fields {fields} {value} {path} {readOnly} />
