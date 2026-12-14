<script lang="ts">
  import type { Component } from "svelte";
  import Layout from "./+layout.svelte";

  // Test-only: a content types route inside its layout, as the router mounts it.
  let { Page }: { Page: Component } = $props();
</script>

<Layout><Page /></Layout>
