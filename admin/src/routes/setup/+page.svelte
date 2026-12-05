<script lang="ts">
  import { tick } from "svelte";
  import { goto } from "$app/navigation";
  import { request } from "#lib/api/client.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { resolve } from "$app/paths";
  import { t } from "#lib/i18n/t.ts";
  import { errorText, session, signIn, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Password from "#lib/ui/Password.svelte";

  const fields = ["name", "email", "password"] as const;
  let tryAnyway = $state(false);
  let values = $state({ name: "", email: "", password: "" });
  let errors = $state<{ path: string; message: string }[]>([]);
  let error = $state<Problem>();
  let done = $state(false);
  let busy = $state(false);
  let summary = $state<HTMLElement>();

  const fieldError = (name: string) => errors.find((e) => e.path === name)?.message;
  const label = (path: string) =>
    path === "name" ? t("setup.name") : path === "email" ? t("signIn.email") : path === "password" ? t("signIn.password") : path;

  // The router would treat the hash as a navigation; move focus to the field instead.
  function toField(e: MouseEvent, id: string) {
    e.preventDefault();
    document.getElementById(id)?.focus();
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = undefined;
    errors = [];
    const email = values.email.trim();
    try {
      await request("POST", "/api/setup", { json: { ...values, email } });
    } catch (err) {
      busy = false;
      if (err instanceof ApiError && err.status === 409) {
        // Someone finished setup first; from here sign-in is the way in.
        session.setup.needed = false;
        done = true;
        values.password = "";
      } else if (err instanceof ApiError && err.status === 422 && err.errors.length) {
        errors = err.errors;
        // Focus the summary once it's drawn, so the errors are read out first.
        await tick();
        summary?.focus();
      } else {
        error = errorText(err);
      }
      return;
    }
    // Setup doesn't sign in, so sign in with what was just typed.
    session.setup.needed = false;
    try {
      if ((await signIn(email, values.password)) === "ok") {
        await goto(resolve("/"), { replaceState: true });
        return;
      }
      error = { text: t("errors.cookie") };
      values.password = "";
    } catch (err) {
      error = errorText(err);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:head>
  <title>{t("setup.title")} · {t("app.title")}</title>
</svelte:head>

<main>
  <h1>{t("setup.title")}</h1>
  {#if !window.isSecureContext && !tryAnyway}
    <Banner text={t("errors.insecure", { origin: location.origin, port: location.port || "80" })}>
      <button type="button" onclick={() => (tryAnyway = true)}>{t("errors.tryAnyway")}</button>
    </Banner>
  {:else if done}
    <Banner text={t("setup.done")}>
      <a href={resolve("sign-in/")}>{t("setup.signInInstead")}</a>
    </Banner>
  {:else}
    <p>{t("setup.welcome")}</p>
    {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
    {#if errors.length}
      <!-- Focused when drawn, so it is read out; a live role as well would read it twice. -->
      <div class="summary" tabindex="-1" bind:this={summary}>
        <h2>{t("form.errorsHeading", { count: errors.length })}</h2>
        <ul>
          {#each errors as e (e.path + e.message)}
            <li>
              {#if (fields as readonly string[]).includes(e.path)}
                <a href="#{e.path}" onclick={(ev) => toField(ev, e.path)}>{label(e.path)}: {e.message}</a>
              {:else}
                {label(e.path)}: {e.message}
              {/if}
            </li>
          {/each}
        </ul>
      </div>
    {/if}
    <form method="post" onsubmit={submit} novalidate>
      <label for="name">{t("setup.name")}</label>
      <input
        id="name"
        type="text"
        bind:value={values.name}
        autocomplete="name"
        required
        aria-invalid={!!fieldError("name")}
        aria-describedby={fieldError("name") ? "name-error" : undefined}
      />
      {#if fieldError("name")}<p class="field-error" id="name-error">{fieldError("name")}</p>{/if}

      <label for="email">{t("signIn.email")}</label>
      <input
        id="email"
        type="email"
        bind:value={values.email}
        autocomplete="username"
        required
        aria-invalid={!!fieldError("email")}
        aria-describedby={fieldError("email") ? "email-error" : undefined}
      />
      {#if fieldError("email")}<p class="field-error" id="email-error">{fieldError("email")}</p>{/if}

      <label for="password">{t("signIn.password")}</label>
      <Password
        id="password"
        bind:value={values.password}
        autocomplete="new-password"
        required
        aria-invalid={!!fieldError("password")}
        aria-describedby={fieldError("password") ? "password-error password-hint" : "password-hint"}
      />
      <p class="hint" id="password-hint">{t("setup.passwordHint")}</p>
      {#if fieldError("password")}<p class="field-error" id="password-error">{fieldError("password")}</p>{/if}

      <button class="primary" type="submit" disabled={busy}>
        {busy ? t("setup.busy") : t("setup.submit")}
      </button>
    </form>
  {/if}
</main>

<style>
  main {
    box-sizing: border-box;
    max-width: 30rem;
    margin: 4rem auto;
    padding: 2rem 1.5rem;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
  }
  h1 {
    margin: 0 0 0.5rem;
    font-size: 1.25rem;
  }
  .summary {
    border: 1px solid var(--c-danger);
    border-left-width: 4px;
    border-radius: 4px;
    padding: 0.75rem 1rem;
    margin-bottom: 1rem;
  }
  .summary h2 {
    margin: 0;
    font-size: 1rem;
  }
  .summary ul {
    margin: 0.5rem 0 0;
    padding-left: 1.25rem;
  }
  .primary {
    margin-top: 1.5rem;
  }
  @media (max-width: 32rem) {
    main {
      margin: 0;
      border: 0;
      border-radius: 0;
    }
  }
</style>
