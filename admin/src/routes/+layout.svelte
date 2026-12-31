<script lang="ts">
  import "#lib/ui/tokens.css";
  import "#lib/ui/forms.css";
  import { page } from "$app/state";
  import { t } from "#lib/i18n/t.ts";
  import { navItems } from "#lib/nav.ts";
  import { session } from "#lib/session.svelte.ts";
  import { said } from "#lib/ui/announce.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorScreen from "#lib/ui/ErrorScreen.svelte";
  import ReSignIn from "#lib/ui/ReSignIn.svelte";
  import Sidebar from "#lib/ui/Sidebar.svelte";
  import TopBar from "#lib/ui/TopBar.svelte";

  let { children, data } = $props();
  // Sign-in and setup stand alone; every other screen sits in the sidebar and top bar.
  const shell = $derived(session.me && !/^\/admin\/(sign-in|setup)\b/.test(page.url.pathname));
  const items = $derived(navItems(session.schemas, session.access));
</script>

<svelte:head>
  <title>{t("app.title")}</title>
</svelte:head>

{#snippet reload()}
  {#if session.appUpdated || session.modelChanged}
    <div class="reload">
      <Banner text={session.appUpdated ? t("app.updated") : t("app.modelChanged")}>
        <button class="primary" type="button" onclick={() => location.reload()}>{t("session.reload")}</button>
      </Banner>
    </div>
  {/if}
  {#if session.accessNotice}
    <div class="reload">
      <Banner
        tone="info"
        text={session.accessNotice === "abilities"
          ? t("session.abilitiesChanged")
          : t("session.roleChanged", { role: session.accessNotice.role })}
      >
        <button type="button" onclick={() => (session.accessNotice = null)}>{t("session.dismiss")}</button>
      </Banner>
    </div>
  {/if}
{/snippet}

<!-- Always mounted, on every screen: what an info banner says is read out here. First, not
     last: after a tall screen its box gave the window a scroll it shouldn't have. -->
<p role="status" class="vh">{said.text}</p>

{#if data.bootError}
  <ErrorScreen text={data.bootError.text} requestId={data.bootError.requestId} />
{:else if shell}
  <div class="shell">
    <Sidebar {items} />
    <div class="work">
      <TopBar />
      {@render reload()}
      {@render children()}
    </div>
  </div>
{:else}
  {@render reload()}
  {@render children()}
{/if}

{#if session.expired && session.me}
  <ReSignIn />
{/if}

<style>
  .shell {
    display: flex;
    min-height: 100vh;
  }
  .work {
    flex: 1;
    min-width: 0;
  }
  .reload {
    padding: 1rem 1rem 0;
  }
  .reload :global(button) {
    margin-top: 0.5rem;
  }
</style>
