<script lang="ts">
  import { goto } from "$app/navigation";
  import { t } from "#lib/i18n/t.ts";
  import { safeNext } from "#lib/next.ts";
  import { errorText, signIn, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Password from "#lib/ui/Password.svelte";

  // The session cookie is `__Host-…; Secure`: off https and localhost the browser drops it.
  let tryAnyway = $state(false);
  let email = $state("");
  let password = $state("");
  let input = $state<HTMLInputElement>();
  let error = $state<Problem>();
  let busy = $state(false);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = undefined;
    try {
      if ((await signIn(email.trim(), password)) === "ok") {
        const next = safeNext(new URLSearchParams(location.search).get("next"), location.origin);
        try {
          // safeNext gives a path under /admin/ already, so it isn't resolved again.
          // eslint-disable-next-line svelte/no-navigation-without-resolve
          await goto(next, { replaceState: true });
        } catch {
          // The router refuses a path it has no route for; a page load shows the admin's 404.
          location.replace(next);
        }
        return;
      }
      error = { text: t("errors.cookie") };
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
    input?.focus();
  }
</script>

<svelte:head>
  <title>{t("signIn.title")} · {t("app.title")}</title>
</svelte:head>

<main>
  <h1>{t("signIn.brand")}</h1>
  {#if !window.isSecureContext && !tryAnyway}
    <Banner text={t("errors.insecure", { origin: location.origin, port: location.port || "80" })}>
      <button type="button" onclick={() => (tryAnyway = true)}>{t("errors.tryAnyway")}</button>
    </Banner>
  {:else}
    {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
    <form method="post" onsubmit={submit}>
      <label for="email">{t("signIn.email")}</label>
      <input id="email" type="email" bind:value={email} autocomplete="username" required />
      <label for="password">{t("signIn.password")}</label>
      <Password id="password" bind:value={password} bind:input autocomplete="current-password" required />
      <button class="primary" type="submit" disabled={busy}>
        {busy ? t("signIn.busy") : t("signIn.submit")}
      </button>
    </form>
    <p class="hint">{t("signIn.forgot")}</p>
  {/if}
</main>

<style>
  main {
    box-sizing: border-box;
    max-width: 24rem;
    margin: 4rem auto;
    padding: 2rem 1.5rem;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
  }
  h1 {
    margin: 0 0 1rem;
    font-size: 1.25rem;
  }
  h1::before {
    content: "◆ " / "";
    color: var(--c-accent);
  }
  .primary {
    margin-top: 1.5rem;
  }
  .hint {
    margin-top: 1.5rem;
  }
  @media (max-width: 26rem) {
    main {
      margin: 0;
      border: 0;
      border-radius: 0;
    }
  }
</style>
