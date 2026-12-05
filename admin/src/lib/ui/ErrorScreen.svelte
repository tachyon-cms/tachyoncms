<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import Banner from "./Banner.svelte";

  let { text, requestId }: { text: string; requestId?: string } = $props();
</script>

<main>
  <h1>{t("errors.heading")}</h1>
  <Banner {text} {requestId} />
  <!-- A full load starts over, from the server's first answer. -->
  <button class="primary" type="button" onclick={() => location.reload()}>{t("errors.retry")}</button>
</main>

<style>
  main {
    max-width: 40rem;
    margin: 0 auto;
    padding: 2rem 1rem;
  }
  h1 {
    font-size: 1.25rem;
  }
</style>
