<script lang="ts">
  import { page } from "$app/state";
  import { t } from "#lib/i18n/t.ts";
  import ErrorScreen from "#lib/ui/ErrorScreen.svelte";
</script>

<ErrorScreen text={page.error?.message ?? t("errors.unexpected")} requestId={page.error?.requestId} />
