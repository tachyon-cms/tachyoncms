<script lang="ts">
  import "#lib/ui/tokens.css";
  import { t } from "#lib/i18n/t.ts";

  let { children } = $props();
</script>

<svelte:head>
  <title>{t("app.title")}</title>
</svelte:head>

{@render children()}
