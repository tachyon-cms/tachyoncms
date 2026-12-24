<script lang="ts">
  // Your account › Password and sessions (D15). The password form; the sessions table joins in 5.3.
  import { tick } from "svelte";
  import { ApiError } from "#lib/api/errors.ts";
  import type { SummaryItem } from "#lib/form/errors.ts";
  import { LOCALE, t } from "#lib/i18n/t.ts";
  import { errorText, heldRequest, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import Password from "#lib/ui/Password.svelte";
  import { checkPassword, problemText } from "#lib/users/password.ts";
  import { listKeys, listSessions } from "#lib/users/sessions.ts";
  import { usersText } from "#lib/users/users.ts";

  const id = $props.id();
  // C11: problemText's words live in users.json.
  const ready = usersText();

  // Unknown (loading, or a list that failed) leaves the count out rather than say a wrong one.
  let others = $state<number>();
  let keys = $state<number>();
  // Only the latest load writes, so an earlier answer arriving late can't put back an old count.
  let loads = 0;
  function load() {
    const n = ++loads;
    others = keys = undefined;
    listSessions().then(
      (s) => n === loads && (others = s.filter((x) => !x.current).length),
      () => {},
    );
    // An expired key has stopped already; only live ones stop because of the change.
    listKeys().then(
      (k) => n === loads && (keys = k.filter((x) => !x.expiresAt || Date.parse(x.expiresAt) > Date.now()).length),
      () => {},
    );
  }
  load();

  // None says nothing; an unknown count gets the words without one.
  const part = (n: number | undefined, words: (v?: { count: number }) => string) => (n === 0 ? [] : [words(n === undefined ? undefined : { count: n })]);
  const warning = $derived(
    t("account.password.warning", {
      parts: new Intl.ListFormat(LOCALE).format([
        ...part(others, (v) => t("account.password.sessions", v)),
        ...part(keys, (v) => t("account.password.keys", v)),
        t("account.password.links"),
      ]),
    }),
  );

  let current = $state("");
  let next = $state("");
  let errors = $state<{ current?: string; new?: string }>({});
  let problem = $state<Problem>();
  let changed = $state(false);
  let sending = $state(false);
  let summary = $state<HTMLElement>();
  const items = $derived<SummaryItem[]>([
    ...(errors.current ? [{ label: t("account.currentPassword"), message: errors.current, target: `${id}-current` }] : []),
    ...(errors.new ? [{ label: t("account.password.new"), message: errors.new, target: `${id}-new` }] : []),
  ]);

  async function refused(found: typeof errors) {
    errors = found;
    await tick();
    summary?.focus();
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (sending) return;
    problem = undefined;
    changed = false;
    const bad = checkPassword(next, session.me?.email ?? "");
    if (!current || bad) return refused({ current: current ? undefined : t("account.password.currentRequired"), new: bad ? problemText(bad) : undefined });
    errors = {};
    sending = true;
    try {
      await heldRequest("POST", "/api/auth/password", { json: { current, new: next } });
      current = next = "";
      changed = true;
      load();
    } catch (err) {
      // S19: the code, never the sentence, says it's the current password.
      const atNew = err instanceof ApiError && err.status === 422 ? err.errors.find((x) => x.path === "new") : undefined;
      if (err instanceof ApiError && err.status === 403 && err.code === "current_password") await refused({ current: t("account.profile.wrongPassword") });
      else if (atNew) await refused({ new: atNew.message });
      else problem = errorText(err);
    } finally {
      sending = false;
    }
  }
</script>

{#await ready then}
  <h2 id="{id}-heading">{t("account.password.heading")}</h2>
  <form aria-labelledby="{id}-heading" novalidate onsubmit={submit}>
    {#if items.length}<ErrorSummary {items} bind:element={summary} onreveal={(target) => document.getElementById(target)?.focus()} />{/if}
    <label for="{id}-current">{t("account.currentPassword")}</label>
    <Password
      id="{id}-current"
      autocomplete="current-password"
      required
      aria-invalid={errors.current ? "true" : undefined}
      aria-describedby={errors.current ? `${id}-current-err` : undefined}
      bind:value={current}
    />
    {#if errors.current}<p id="{id}-current-err" class="field-error">{errors.current}</p>{/if}
    <label for="{id}-new">{t("account.password.new")}</label>
    <Password
      id="{id}-new"
      autocomplete="new-password"
      required
      aria-invalid={errors.new ? "true" : undefined}
      aria-describedby={errors.new ? `${id}-hint ${id}-new-err` : `${id}-hint`}
      bind:value={next}
    />
    <p id="{id}-hint" class="hint">{t("account.password.hint")}</p>
    {#if errors.new}<p id="{id}-new-err" class="field-error">{errors.new}</p>{/if}
    <p>{warning}</p>
    <button class="primary" type="submit" disabled={sending}>{sending ? t("account.password.sending") : t("account.password.submit")}</button>
    <!-- Always mounted, so the change is read out; the banner shows it without saying it again.
         Not LiveRegion: importing it here split its CSS into a chunk of its own. -->
    <p role="status" class="vh">{changed ? t("account.password.changed") : ""}</p>
    {#if changed}<Banner tone="info" live={false} text={t("account.password.changed")} />{/if}
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
  </form>
{:catch e}
  <Banner text={errorText(e).text} />
{/await}
