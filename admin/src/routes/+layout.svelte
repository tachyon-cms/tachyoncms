<script lang="ts">
  import "#lib/ui/tokens.css";
  import "#lib/ui/forms.css";
  import { t } from "#lib/i18n/t.ts";
  import { session } from "#lib/session.svelte.ts";
  import ReSignIn from "#lib/ui/ReSignIn.svelte";

  let { children } = $props();
</script>

<svelte:head>
  <title>{t("app.title")}</title>
</svelte:head>

{@render children()}

{#if session.expired && session.me}
  <ReSignIn />
{/if}
