<script lang="ts">
  import "#lib/ui/tokens.css";
  import "#lib/ui/forms.css";
  import { t } from "#lib/i18n/t.ts";
  import { session } from "#lib/session.svelte.ts";
  import ErrorScreen from "#lib/ui/ErrorScreen.svelte";
  import ReSignIn from "#lib/ui/ReSignIn.svelte";

  let { children, data } = $props();
</script>

<svelte:head>
  <title>{t("app.title")}</title>
</svelte:head>

{#if data.bootError}
  <ErrorScreen text={data.bootError.text} requestId={data.bootError.requestId} />
{:else}
  {@render children()}
{/if}

{#if session.expired && session.me}
  <ReSignIn />
{/if}
