<script lang="ts">
  import { resolve } from "$app/paths";
  import { t } from "#lib/i18n/t.ts";
</script>

<!-- No list and no read-only view for whoever lacks the Schemas ability (D2): nothing is
     fetched, so no schema detail reaches them. -->
<main>
  <h1>{t("nav.contentTypes")}</h1>
  <p>{t("types.noPermission")}</p>
  <p><a href={resolve("/")}>{t("nav.dashboard")}</a></p>
</main>

<style>
  main {
    padding: 1.5rem 1rem;
  }
  h1 {
    margin: 0 0 1rem;
    font-size: 1.5rem;
  }
  p {
    max-width: 40rem;
  }
  a {
    display: inline-block;
    min-height: 1.5rem;
  }
</style>
