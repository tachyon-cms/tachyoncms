<script lang="ts">
  // Stands in for the editor view in tests: hands each set of props it's drawn with to `globalThis.viewSpy`.
  import type { SchemaEntry } from "#lib/session.svelte.ts";
  let { baseline, world }: { baseline: SchemaEntry | null; world: SchemaEntry[] } = $props();
  $effect(() => (globalThis as { viewSpy?: (b: SchemaEntry | null, w: SchemaEntry[]) => void }).viewSpy?.(baseline, world));
</script>
