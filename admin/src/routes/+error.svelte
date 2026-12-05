<script lang="ts">
  import { page } from "$app/state";
  import { t } from "#lib/i18n/t.ts";
  import { session } from "#lib/session.svelte.ts";
  import ErrorScreen from "#lib/ui/ErrorScreen.svelte";
</script>

<!-- A screen whose code is gone after an upgrade: the layout's banner offers the reload. -->
{#if !session.appUpdated}
  <ErrorScreen text={page.error?.message ?? t("errors.unexpected")} requestId={page.error?.requestId} />
{/if}
