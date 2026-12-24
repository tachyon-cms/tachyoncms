<script lang="ts">
  import type { Snippet } from "svelte";
  import { page } from "$app/state";
  import text from "#lib/i18n/account.json";
  import { addText, t } from "#lib/i18n/t.ts";
  import { accountHref } from "#lib/nav.ts";

  addText(text);
  let { children }: { children: Snippet } = $props();
  // No ability gate: every signed-in user has an account (D2).
  const TABS = [
    { href: accountHref(), label: t("account.tab.profile") },
    { href: accountHref("security"), label: t("account.tab.security") },
    { href: accountHref("keys"), label: t("account.tab.keys") },
  ];
</script>

<svelte:head>
  <title>{t("account.menu")} · {t("app.title")}</title>
</svelte:head>

<main>
  <h1 id="account-heading">{t("account.menu")}</h1>
  <nav aria-labelledby="account-heading">
    {#each TABS as tab (tab.href)}
      <a href={tab.href} aria-current={page.url.pathname === tab.href ? "page" : undefined}>{tab.label}</a>
    {/each}
  </nav>
  {@render children()}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
    max-width: 72rem;
  }
  h1 {
    margin: 0 0 0.5rem;
    font-size: 1.5rem;
  }
  nav {
    display: flex;
    gap: 1rem;
    margin-bottom: 1.5rem;
  }
  [aria-current] {
    font-weight: 600;
    text-decoration: none;
  }
</style>
