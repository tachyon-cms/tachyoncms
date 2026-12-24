<script lang="ts">
  // D2: what the users routes (and Roles, with `ownAccount` off) show without the users
  // ability. Its text is in users.json, so the screen awaits usersText() before it (C11).
  import { resolve } from "$app/paths";
  import { t } from "#lib/i18n/t.ts";
  import { accountHref } from "#lib/nav.ts";

  let { ownAccount = true }: { ownAccount?: boolean } = $props();
  const [before, after] = t("users.ownAccount").split("{link}");
</script>

<h1>{t("nav.users")}</h1>
<p>{t("users.noPermission")}</p>
{#if ownAccount}<p>{before}<a href={accountHref()}>{t("account.menu")}</a>{after}</p>{/if}
<p><a href={resolve("/")}>{t("nav.dashboard")}</a></p>
