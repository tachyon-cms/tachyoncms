<script lang="ts">
  import type { Snippet } from "svelte";
  import NoPermission from "#lib/builder/NoPermission.svelte";
  import { t } from "#lib/i18n/t.ts";
  import { session } from "#lib/session.svelte.ts";

  let { children }: { children: Snippet } = $props();
</script>

<svelte:head>
  <title>{t("nav.contentTypes")} · {t("app.title")}</title>
</svelte:head>

<!-- The one gate for every content types route: without the Schemas ability, no route
     mounts, so none of them fetches anything (D2). -->
<!-- Never add a +page.ts or `load` under content-types: it would fetch before this gate runs, so components fetch instead. -->
{#if session.access?.schemas}
  {@render children()}
{:else}
  <NoPermission />
{/if}
