<script lang="ts">
  // D2: what the users routes (and Roles, with `ownAccount` off) show without the users
  // ability. Its text is in users.json, so it awaits usersText() first (C11).
  import { resolve } from "$app/paths";
  import { t } from "#lib/i18n/t.ts";
  import { accountHref } from "#lib/nav.ts";
  import { errorText } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import { usersText } from "#lib/users/users.ts";

  let { ownAccount = true, heading = t("nav.users") }: { ownAccount?: boolean; heading?: string } = $props();
</script>

<!-- Focusable, so a page that swaps to this text under you can put focus on it (D19). -->
<h1 tabindex="-1">{heading}</h1>
{#await usersText() then}
  {@const [before, after] = t("users.ownAccount").split("{link}")}
  <p>{t("users.noPermission")}</p>
  {#if ownAccount}<p>{before}<a href={accountHref()}>{t("account.menu")}</a>{after}</p>{/if}
  <p><a href={resolve("/")}>{t("nav.dashboard")}</a></p>
{:catch e}
  <!-- Its text didn't load (a lost connection): say so under the heading, not a blank page. -->
  <Banner text={errorText(e).text} />
  <p><a href={resolve("/")}>{t("nav.dashboard")}</a></p>
{/await}
