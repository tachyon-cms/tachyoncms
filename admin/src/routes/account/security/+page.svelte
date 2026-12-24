<script lang="ts">
  // Your account › Password and sessions (D15): the password form, and where you're signed in.
  import { tick } from "svelte";
  import { ApiError } from "#lib/api/errors.ts";
  import type { SummaryItem } from "#lib/form/errors.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { LOCALE, t } from "#lib/i18n/t.ts";
  import { errorText, heldRequest, session, signOut, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import Password from "#lib/ui/Password.svelte";
  import Table from "#lib/ui/Table.svelte";
  import { deviceText, deviceWords } from "#lib/users/agent.ts";
  import Confirm from "#lib/users/Confirm.svelte";
  import { checkPassword, problemText } from "#lib/users/password.ts";
  import { listKeys, listSessions, type SessionInfo } from "#lib/users/sessions.ts";
  import { usersText } from "#lib/users/users.ts";

  const id = $props.id();
  // C11: problemText's words live in users.json.
  const ready = usersText();

  // Unknown (loading, or a list that failed) leaves the count out rather than say a wrong one.
  let others = $state<number>();
  let keys = $state<number>();
  // The table keeps its rows while a reload is out, so a row's button keeps its focus.
  let rows = $state<SessionInfo[]>();
  let listProblem = $state<Problem>();
  // Only the latest load writes, so an earlier answer arriving late can't put back an old count.
  let loads = 0;
  function load() {
    const n = ++loads;
    others = keys = undefined;
    listSessions().then(
      (s) => {
        if (n !== loads) return;
        rows = s;
        others = s.filter((x) => !x.current).length;
        listProblem = undefined;
      },
      (e) => n === loads && (listProblem = errorText(e)),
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
  // The page's one live region: a password change, or sessions ended.
  let said = $state("");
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
    said = "";
    const bad = checkPassword(next, session.me?.email ?? "");
    if (!current || bad) return refused({ current: current ? undefined : t("account.password.currentRequired"), new: bad ? problemText(bad) : undefined });
    errors = {};
    sending = true;
    try {
      await heldRequest("POST", "/api/auth/password", { json: { current, new: next } });
      current = next = "";
      changed = true;
      said = t("account.password.changed");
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

  const device = (s: SessionInfo) => deviceText(deviceWords(s.userAgent));
  const day = new Intl.DateTimeFormat(LOCALE, { day: "numeric", month: "short" });
  const exact = new Intl.DateTimeFormat(LOCALE, { dateStyle: "medium", timeStyle: "short" });
  const date = (iso: string) => day.format(new Date(iso));
  // The server moves lastSeenAt at most once a minute, so two minutes still reads as now.
  const activeNow = (s: SessionInfo) => s.current || Date.now() - Date.parse(s.lastSeenAt) < 120_000;
  const elsewhere = $derived(rows?.filter((s) => !s.current) ?? []);
  // Two rows with the same device words are told apart by the IP, else by when each was seen.
  function named(s: SessionInfo): string {
    const same = (rows ?? []).filter((x) => x.id !== s.id && device(x) === device(s));
    if (!same.length) return device(s);
    const detail = s.ip && !same.some((x) => x.ip === s.ip) ? s.ip : t("account.sessions.seen", { when: activeNow(s) ? t("time.justNow") : ago(s.lastSeenAt) });
    return t("account.sessions.named", { device: device(s), detail });
  }

  let heading = $state<HTMLElement>();
  // The open confirm: one session, or every other one.
  let asking = $state<SessionInfo | "others">();
  let ending = $state(false);
  let progress = $state("");
  let refusal = $state<Problem>();
  let opener = $state<HTMLElement>();

  function ask(what: SessionInfo | "others", e: MouseEvent) {
    refusal = undefined;
    opener = e.currentTarget as HTMLElement;
    asking = what;
  }

  async function leave() {
    listProblem = undefined;
    try {
      await signOut();
    } catch (e) {
      listProblem = errorText(e);
    }
  }

  /** Ends one session; 404 means it's gone already, which is what was asked. */
  async function endOne(s: SessionInfo) {
    try {
      await heldRequest("DELETE", `/api/auth/sessions/${encodeURIComponent(s.id)}`);
    } catch (e) {
      if (!(e instanceof ApiError && e.status === 404)) throw e;
    }
    rows = rows?.filter((x) => x.id !== s.id);
  }

  async function confirmEnd() {
    if (ending || !asking) return;
    const one = asking === "others" ? undefined : asking;
    const list = one ? [one] : elsewhere;
    // The row after the one ended takes the focus; ending them all leaves the heading.
    // By id: a reload since the confirm opened holds fresh objects.
    const at = one ? (rows?.findIndex((x) => x.id === one.id) ?? -1) : -1;
    const after = at < 0 ? undefined : rows?.[at + 1];
    // Before it's gone: told apart from rows that are still there.
    const name = one && named(one);
    ending = true;
    refusal = undefined;
    let done = 0;
    try {
      for (const s of list) {
        if (!one) progress = t("account.sessions.progress", { n: done + 1, count: list.length });
        await endOne(s);
        done++;
      }
    } catch (e) {
      const why = errorText(e);
      const left = list.slice(done).map(named);
      refusal = one ? why : { ...why, text: t("account.sessions.stopped", { count: left.length, left: new Intl.ListFormat(LOCALE).format(left), reason: why.text }) };
      return;
    } finally {
      ending = false;
      progress = "";
      // Whatever ended, the table and the warning read the server again.
      if (done) load();
    }
    asking = undefined;
    // Emptied first, so the same sentence twice in a row is read out twice.
    said = "";
    await tick();
    said = name ? t("account.sessions.ended", { device: name }) : t("account.sessions.endedAll", { count: done });
    await tick();
    (after ? document.querySelector<HTMLElement>(`[data-session="${after.id}"]`) : heading)?.focus();
  }
</script>

{#snippet when(s: SessionInfo)}
  {#if activeNow(s)}{t("account.sessions.activeNow")}{:else}<time datetime={s.lastSeenAt} title={exact.format(new Date(s.lastSeenAt))}>{ago(s.lastSeenAt)}</time>{/if}
{/snippet}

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
    {#if changed}<Banner tone="info" live={false} text={t("account.password.changed")} />{/if}
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
  </form>

  <h2 id="{id}-sessions" tabindex="-1" bind:this={heading}>{t("account.sessions.heading")}</h2>
  {#if listProblem}<Banner text={listProblem.text} requestId={listProblem.requestId} />{/if}
  {#if !rows}
    {#if !listProblem}<p>{t("account.sessions.loading")}</p>{/if}
  {:else}
    {#if elsewhere.length}<p><button type="button" onclick={(e) => ask("others", e)}>{t("account.sessions.endAll")}</button></p>{/if}
    <Table
      label={t("account.sessions.heading")}
      columns={[
        { key: "device", label: t("account.sessions.col.device") },
        { key: "activity", label: t("account.sessions.col.activity") },
        { key: "action", label: "" },
      ]}
      {rows}
      key={(s) => s.id}
    >
      {#snippet row(s: SessionInfo)}
        <td>
          <span title={s.userAgent ?? undefined}>{device(s)}</span>
          {#if s.ip}<br />{s.ip}{/if}
          {#if s.current}<br /><strong>{t("account.sessions.thisDevice")}</strong>{/if}
        </td>
        <td>
          {@render when(s)}<br />{t("account.sessions.signedIn", { date: date(s.createdAt) })}<br />{t("account.sessions.ends", { date: date(s.expiresAt) })}
        </td>
        <td>
          {#if s.current}
            <button type="button" data-session={s.id} onclick={leave}>{t("account.sessions.signOut")} <span class="vh">{named(s)}</span></button>
          {:else}
            <button type="button" data-session={s.id} onclick={(e) => ask(s, e)}>{t("account.sessions.end")} <span class="vh">{named(s)}</span></button>
          {/if}
        </td>
      {/snippet}
    </Table>
  {/if}
  <!-- Always mounted, so what happened is read out; a banner shows it without saying it again.
       Not LiveRegion: importing it here split its CSS into a chunk of its own. -->
  <p role="status" class="vh">{said}</p>

  {#if asking}
    {@const one = asking === "others" ? undefined : asking}
    <Confirm
      title={one ? t("account.sessions.endTitle", { device: named(one) }) : t("account.sessions.endAllTitle", { count: elsewhere.length })}
      action={one ? t("account.sessions.end") : t("account.sessions.endAll")}
      busy={ending}
      problem={refusal}
      danger
      {opener}
      onconfirm={confirmEnd}
      oncancel={() => (asking = undefined)}
    >
      <p>{one ? t("account.sessions.endBody") : t("account.sessions.endAllBody", { count: elsewhere.length })}</p>
      <p role="status" class="vh">{progress}</p>
    </Confirm>
  {/if}
{:catch e}
  <Banner text={errorText(e).text} />
{/await}
