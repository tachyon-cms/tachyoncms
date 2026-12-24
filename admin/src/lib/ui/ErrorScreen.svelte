<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import Banner from "./Banner.svelte";

  let { text, requestId }: { text: string; requestId?: string } = $props();
</script>

<main class="error-screen">
  <h1>{t("errors.heading")}</h1>
  <Banner {text} {requestId} />
  <!-- A full load starts over, from the server's first answer. -->
  <button class="primary" type="button" onclick={() => location.reload()}>{t("errors.retry")}</button>
</main>
