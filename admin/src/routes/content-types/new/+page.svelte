<script lang="ts">
  import { page } from "$app/state";
  import Builder from "#lib/builder/Builder.svelte";

  const KINDS = ["collection", "global", "block"] as const;
  const asked = $derived(page.url.searchParams.get("kind"));
  const kind = $derived(KINDS.find((k) => k === asked) ?? "collection");
</script>

{#key kind}<Builder {kind} />{/key}
