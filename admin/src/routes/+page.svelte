<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { errorText, signOut, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";

  let error = $state<Problem>();

  async function leave() {
    error = undefined;
    try {
      await signOut();
    } catch (e) {
      error = errorText(e);
    }
  }
</script>

<main>
  <h1>{t("home.heading")}</h1>
  {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
  <p>{t("home.placeholder")}</p>
  <button type="button" onclick={leave}>{t("signOut.button")}</button>
</main>

<style>
  main {
    max-width: 40rem;
    margin: 0 auto;
    padding: 2rem 1rem;
  }
</style>
