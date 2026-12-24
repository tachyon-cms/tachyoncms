<script lang="ts">
  import { resolve } from "$app/paths";
  import { t } from "#lib/i18n/t.ts";
  import { errorText, reSignIn, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "./Banner.svelte";
  import Dialog from "./Dialog.svelte";
  import Password from "./Password.svelte";

  // Yours as this tab knows it; changed in another session, the new one is typed here.
  let email = $state(session.me?.email ?? "");
  let password = $state("");
  let input = $state<HTMLInputElement>();
  let reload = $state<HTMLButtonElement>();
  let error = $state<Problem>();
  let busy = $state(false);

  // Leaving is a full load, so the unsaved-changes check (beforeunload) gets its say.
  const here = () => encodeURIComponent(location.pathname + location.search + location.hash);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = undefined;
    try {
      if ((await reSignIn(email, password)) === "cookie") error = { text: t("errors.cookie") };
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
    if (error) input?.focus();
  }

  $effect(() => {
    // Another account has the tab: nothing here signs in again, so the password goes.
    if (session.switched) {
      password = "";
      reload?.focus();
    }
  });
</script>

<Dialog title={t("session.expired")}>
  {#if session.switched}
    <Banner
      text={session.otherUser ? t("session.otherUser", { name: session.otherUser }) : t("session.otherUserUnnamed")}
    />
    <button class="primary" type="button" bind:this={reload} onclick={() => location.reload()}>
      {t("session.reload")}
    </button>
  {:else}
    <p>{t("session.expiredBody")}</p>
    {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
    <form method="post" onsubmit={submit}>
      <label for="re-email">{t("signIn.email")}</label>
      <input id="re-email" type="email" bind:value={email} required autocomplete="username" spellcheck="false" aria-describedby="re-email-hint" />
      <p id="re-email-hint" class="hint">{t("session.emailHint")}</p>
      <label for="re-password">{t("signIn.password")}</label>
      <!-- The dialog opens on the password: the email above is most often still yours. -->
      <Password id="re-password" bind:value={password} bind:input autocomplete="current-password" required autofocus />
      <div class="actions">
        <button class="primary" type="submit" disabled={busy}>
          {busy ? t("signIn.busy") : t("signIn.submit")}
        </button>
        <button type="button" onclick={() => location.assign(`/admin/sign-in/?next=${here()}`)}>
          {t("session.cancel")}
        </button>
      </div>
      <p class="other">
        <a href={resolve("sign-in/")} data-sveltekit-reload>{t("session.someoneElse")}</a>
      </p>
    </form>
  {/if}
</Dialog>

<style>
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1.25rem;
  }
  .other {
    margin: 1rem 0 0;
  }
</style>
