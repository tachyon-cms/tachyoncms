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
  import Starter from "#lib/setup/Starter.svelte";
  import { ownsNothing } from "#lib/setup/starter.ts";
  import { forgetSetupToken, setupToken } from "#lib/setup/token.ts";
  import type { Template } from "#lib/setup/templates.ts";

  const fields = ["name", "email", "password"] as const;
  let tryAnyway = $state(false);
  let values = $state({ name: "", email: "", password: "" });
  // From the link the server logs; without one, or when it's refused, the owner pastes it.
  let token = $state(setupToken());
  let askToken = $state(!setupToken());
  let tokenError = $state("");
  let tokenInput = $state<HTMLInputElement>();
  let errors = $state<{ path: string; message: string }[]>([]);
  let error = $state<Problem>();
  let done = $state(false);
  let busy = $state(false);
  let summary = $state<HTMLElement>();
  // Step 2 (D19): what the new install starts with; the starter offers its own Try again.
  let step = $state(1);
  let start = $state<Template["id"] | "nothing">("blog");
  // The chosen template, loaded on Finish so the wizard doesn't carry all three.
  let template = $state<Template>();
  let heading = $state<HTMLElement>();
  const choices = [
    ["blog", t("setup.blog"), t("setup.blogHint")],
    ["business", t("setup.business"), t("setup.businessHint")],
    ["docs", t("setup.docs"), t("setup.docsHint")],
    ["nothing", t("setup.nothing"), t("setup.nothingHint")],
  ] as const;

  const fieldError = (name: string) => errors.find((e) => e.path === name)?.message;
  const label = (path: string) =>
    path === "name" ? t("setup.name") : path === "email" ? t("signIn.email") : path === "password" ? t("signIn.password") : path;

  // The router would treat the hash as a navigation; move focus to the field instead.
  function toField(e: MouseEvent, id: string) {
    e.preventDefault();
    document.getElementById(id)?.focus();
  }

  const dashboard = () => goto(resolve("/"), { replaceState: true });
  const code = (text: string) => text.split("`");

  async function finish(e: SubmitEvent) {
    e.preventDefault();
    if (start === "nothing") return void dashboard();
    const id = start;
    busy = true;
    error = undefined;
    try {
      template = (await import("#lib/setup/templates.ts")).TEMPLATES.find((t) => t.id === id);
    } catch (err) {
      // An old tab after a deploy, or offline: the choice stays, to finish again.
      error = errorText(err);
    } finally {
      busy = false;
    }
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = undefined;
    errors = [];
    tokenError = "";
    const email = values.email.trim();
    try {
      await request("POST", "/api/setup", { json: { ...values, email, token: token.trim() } });
    } catch (err) {
      busy = false;
      if (err instanceof ApiError && err.status === 409) {
        // Someone finished setup first; from here sign-in is the way in.
        session.setup.needed = false;
        done = true;
        values.password = "";
        forgetSetupToken();
      } else if (err instanceof ApiError && err.status === 403 && err.code === "setup_token") {
        // A link's token isn't shown: the field starts empty for the one from the log.
        if (!askToken) token = "";
        forgetSetupToken();
        askToken = true;
        tokenError = t("setup.tokenHint");
        await tick();
        tokenInput?.focus();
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
    token = "";
    forgetSetupToken();
    try {
      if ((await signIn(email, values.password)) === "ok") {
        values.password = "";
        // Only someone who may change schemas can apply a starter, and only to an empty install.
        if (session.access?.schemas && ownsNothing(session.schemas)) {
          step = 2;
          await tick();
          heading?.focus();
        } else await dashboard();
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
  {#if step === 2}
    <h1 tabindex="-1" bind:this={heading} id="start-heading">{t("setup.startTitle")}</h1>
    {#if template}
      <Starter {template}>
        <div class="actions">
          <button class="primary" type="button" onclick={dashboard}>{t("starter.toDashboard")}</button>
        </div>
      </Starter>
    {:else}
      <form method="post" onsubmit={finish}>
        <div class="choices" role="radiogroup" aria-labelledby="start-heading">
          {#each choices as [value, name, hint] (value)}
            <label class="choice">
              <input type="radio" name="start" {value} bind:group={start} aria-describedby="{value}-hint" />
              <span class="choice-name">{name}</span>
              <span class="hint" id="{value}-hint">{#each code(hint) as part, i (i)}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}</span>
            </label>
          {/each}
        </div>
        {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
        <button class="primary" type="submit" disabled={busy}>{t("setup.finish")}</button>
      </form>
    {/if}
  {:else}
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
        {#if askToken}
          <label for="token">{t("setup.token")}</label>
          <input
            id="token"
            type="text"
            bind:this={tokenInput}
            bind:value={token}
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            required
            aria-invalid={!!tokenError}
            aria-describedby={tokenError ? "token-error" : "token-hint"}
          />
          {#if tokenError}
            <p class="field-error" id="token-error">{tokenError}</p>
          {:else}
            <p class="hint" id="token-hint">{t("setup.tokenHint")}</p>
          {/if}
        {/if}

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
  h1:focus {
    outline: none;
  }
  .choices {
    display: grid;
    gap: 0.5rem;
    margin-top: 1rem;
  }
  /* The whole tile is the radio's label, so it's one large target. */
  .choice {
    display: grid;
    grid-template-columns: auto 1fr;
    column-gap: 0.625rem;
    margin: 0;
    padding: 0.75rem 0.875rem;
    border: 1px solid var(--c-border);
    border-radius: 6px;
    cursor: pointer;
  }
  .choice:has(:checked) {
    border-color: var(--c-accent);
    box-shadow: inset 3px 0 0 var(--c-accent);
    background: var(--c-accent-soft);
  }
  .choice input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0.125rem 0 0;
    accent-color: var(--c-accent);
  }
  .choice .hint {
    grid-column: 2;
    font-weight: 400;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
  }
  .actions .primary {
    margin-top: 0;
  }
  @media (max-width: 32rem) {
    main {
      margin: 0;
      border: 0;
      border-radius: 0;
    }
  }
</style>
