<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { accountHref } from "#lib/nav.ts";
  import { humanise } from "#lib/schema/labels.ts";
  import { errorText, session, signOut, type Problem } from "#lib/session.svelte.ts";
  import Banner from "./Banner.svelte";
  import Icon from "./icons/Icon.svelte";

  let error = $state<Problem>();
  const me = $derived(session.me);

  async function leave() {
    error = undefined;
    try {
      await signOut();
    } catch (e) {
      error = errorText(e);
    }
  }
</script>

<header>
  <button class="menu" type="button" popovertarget="sidebar"><Icon name="menu" />{t("nav.menu")}</button>
  {#if me}
    <button class="account" type="button" popovertarget="account-menu">
      {t("account.label", { name: me.name || me.email, role: humanise(me.role) })}<Icon name="chevron" />
    </button>
    <div id="account-menu" popover>
      <!-- The menu stays open across a client-side navigation unless closed here. -->
      <a class="button" href={accountHref()} onclick={(e) => e.currentTarget.closest<HTMLElement>("[popover]")?.hidePopover()}>{t("account.menu")}</a>
      <button type="button" onclick={leave}>{t("signOut.button")}</button>
    </div>
  {/if}
</header>
{#if error}<div class="error"><Banner text={error.text} requestId={error.requestId} /></div>{/if}

<style>
  header {
    position: sticky;
    top: 0;
    z-index: 1;
    display: flex;
    align-items: center;
    gap: 0.5rem;
    min-height: 3rem;
    padding: 0 1rem;
    background: var(--c-surface);
    border-bottom: 1px solid var(--c-line);
  }
  header > button {
    display: flex;
    gap: 0.375rem;
    align-items: center;
    min-height: 2.25rem;
    padding: 0.25rem 0.5rem;
    border-color: transparent;
    background: none;
  }
  .account {
    margin-left: auto;
  }
  @media (min-width: 960px) {
    .menu {
      display: none;
    }
  }
  #account-menu {
    position: fixed;
    inset: 3rem 1rem auto auto;
    margin: 0;
    padding: 0.25rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
    color: var(--c-text);
    box-shadow: 0 4px 16px rgb(17 19 21 / 0.15);
  }
  #account-menu button {
    width: 100%;
    border: 0;
    text-align: left;
  }
  #account-menu a {
    display: block;
    border: 0;
    text-decoration: none;
  }
  .error {
    padding: 1rem 1rem 0;
  }
</style>
