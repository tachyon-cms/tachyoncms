<script lang="ts">
  import { page } from "$app/state";
  import Builder from "#lib/builder/Builder.svelte";
</script>

{#key page.params.slug}<Builder slug={page.params.slug} />{/key}
