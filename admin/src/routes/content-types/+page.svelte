<script lang="ts">
  import NoPermission from "#lib/builder/NoPermission.svelte";
  import { t } from "#lib/i18n/t.ts";
  import { session } from "#lib/session.svelte.ts";
</script>

<svelte:head>
  <title>{t("nav.contentTypes")} · {t("app.title")}</title>
</svelte:head>

<!-- shortcut: a shell; task 11.2 mounts the screen here. -->
{#if !session.access?.schemas}
  <NoPermission />
{:else}
  <main><h1>{t("nav.contentTypes")}</h1></main>
{/if}

<style>
  main {
    padding: 1.5rem 1rem;
  }
  h1 {
    margin: 0;
    font-size: 1.5rem;
  }
</style>
