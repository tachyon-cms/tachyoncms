<script lang="ts">
  // Tools › Jobs (spec D2, D5): background work, newest first, so whoever manages users can see
  // what failed, and retry or cancel it. Without the users ability it's the users routes'
  // refusal, and nothing is fetched.
  import "#lib/jobs/text.ts";
  import { goto } from "$app/navigation";
  import type { ResolvedPathname } from "$app/types";
  import { resolve } from "$app/paths";
  import { page } from "$app/state";
  import { tick } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { t } from "#lib/i18n/t.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { cancelJob, countJobs, listJobs, retryJob, type Job, type JobPage, type JobState } from "#lib/jobs/api.ts";
  import JobRow from "#lib/jobs/JobRow.svelte";
  import { seeFailed } from "#lib/jobs/count.svelte.ts";
  import { KINDS, SCHEMA_KINDS, kindLabel, refusalText } from "#lib/jobs/labels.ts";
  import { docHref, typesHref } from "#lib/nav.ts";
  import { errorText, session, type Problem } from "#lib/session.svelte.ts";
  import Confirm from "#lib/users/Confirm.svelte";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Pager from "#lib/ui/Pager.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import Table from "#lib/ui/Table.svelte";

  type View = "all" | JobState;
  const STATES: JobState[] = ["queued", "running", "failed", "done", "cancelled"];
  const LIMITS = [20, 50, 100];
  const WEEK = 7 * 24 * 60 * 60 * 1000;
  const numbers = new Intl.NumberFormat("en");

  const allowed = $derived(!!session.access?.users);
  const params = $derived(page.url.searchParams);
  // A state this admin doesn't know (a typo, a newer server's) counts as none asked for.
  const asked = $derived(["all", ...STATES].find((s) => s === params.get("state")) as View | undefined);
  const kind = $derived(params.get("kind") || undefined);
  const at = $derived(Math.max(1, Number(params.get("page")) || 1));
  const limit = $derived(LIMITS.includes(Number(params.get("limit"))) ? Number(params.get("limit")) : LIMITS[0]);
  // No state asked for: Failed when anything failed in the last 7 days, else All (D2).
  let recent = $state<boolean>();
  const view = $derived<View | undefined>(
    asked ?? (recent === undefined ? undefined : recent ? "failed" : "all"),
  );
  let counts = $state<Partial<Record<View, number>>>({});
  let data = $state<JobPage>();
  let failed = $state<Problem>();
  // Bumped by Try again and by each poll, so the counts and the page are read again.
  let reads = $state(0);
  const opened = new SvelteSet<string>();
  let visible = $state(document.visibilityState !== "hidden");
  let heading = $state<HTMLElement>();
  // The filters the rows on screen were read for: rows from other filters never show.
  let shown = "";
  const key = $derived(`${view} ${kind} ${at} ${limit}`);
  // What a Retry or Cancel did, read out (D5).
  let said = $state("");
  // A refused Retry, and for changed_since where to make it again: the post, or Content types.
  let refusal = $state<Problem & { href?: ResolvedPathname; link?: string }>();
  let refusalBox = $state<HTMLElement>();
  // Jobs with a Retry on its way: a second press of the same one does nothing.
  const retrying = new SvelteSet<string>();
  // The job whose Cancel is being confirmed, and the button that asked.
  let asking = $state<{ job: Job; opener: HTMLElement }>();
  let cancelling = $state(false);
  let cancelProblem = $state<Problem>();

  /** This screen's address with `over` applied; a new view or kind starts at page 1. */
  function go(over: { state?: View; kind?: string; page?: number; limit?: number }): ReturnType<typeof resolve> {
    const state = "state" in over ? over.state : asked;
    const p = over.page ?? ("state" in over || "kind" in over ? 1 : at);
    const l = over.limit ?? limit;
    const q = new URLSearchParams(
      Object.entries({ state, kind: "kind" in over ? over.kind : kind, page: p > 1 ? p : undefined, limit: l !== LIMITS[0] ? l : undefined }).flatMap(([k, v]) =>
        v === undefined ? [] : [[k, String(v)]],
      ),
    );
    const search: "" | `?${string}` = q.size ? `?${q}` : "";
    return resolve(`tools/jobs/${search}`);
  }

  $effect(() => {
    // Read once: a poll mustn't swap the view from under you.
    if (!allowed || asked || recent !== undefined) return;
    void reads;
    const ctl = new AbortController();
    countJobs({ state: "failed", since: new Date(Date.now() - WEEK).toISOString() }, ctl.signal).then(
      (n) => (recent = n > 0),
      (e: unknown) => {
        if (!ctl.signal.aborted) failed = errorText(e);
      },
    );
    return () => ctl.abort();
  });

  $effect(() => {
    if (!allowed) return;
    void reads;
    const ctl = new AbortController();
    const all = ["all", ...STATES] as View[];
    Promise.all(all.map((s) => countJobs({ state: s === "all" ? undefined : s }, ctl.signal))).then(
      (ns) => (counts = Object.fromEntries(all.map((s, i) => [s, ns[i]]))),
      () => {}, // the page's own read says what went wrong
    );
    return () => ctl.abort();
  });

  $effect(() => {
    if (!allowed || !view) return;
    void reads;
    const k = key;
    // Another view's rows, or its error, or what an action there said, never show over this one.
    if (k !== shown) [data, failed, refusal, said] = [undefined, undefined, undefined, ""];
    const ctl = new AbortController();
    listJobs({ state: view === "all" ? undefined : view, kind, page: at, limit }, ctl.signal).then(
      (p) => {
        // Overtaken (an action's re-read aborts a poll that left before it): its rows are older.
        if (ctl.signal.aborted) return;
        const had = document.activeElement;
        const ids = data?.docs.map((j) => j.id) ?? [];
        [data, failed, shown] = [p, undefined, k];
        // The Failed view's first page, unfiltered, shows the newest failure: seen (spec D3).
        if (view === "failed" && at === 1 && !kind && p.docs[0]?.finishedAt) seeFailed({ id: p.docs[0].id, finishedAt: p.docs[0].finishedAt });
        if (had?.closest("tbody")) void tick().then(() => refocus(had, ids));
        // Past the end (jobs finished while polling): the last page that has rows.
        const last = Math.max(1, Math.ceil(p.totalDocs / limit));
        if (!p.docs.length && at > last) void goto(go({ page: last }), { replaceState: true });
      },
      (e: unknown) => {
        if (!ctl.signal.aborted) failed = errorText(e);
      },
    );
    return () => ctl.abort();
  });

  $effect(() => {
    const seen = () => (visible = document.visibilityState !== "hidden");
    document.addEventListener("visibilitychange", seen);
    return () => document.removeEventListener("visibilitychange", seen);
  });
  // Every 5 s while the tab is shown and a row on screen can still change (D2). The keyed rows
  // update in place, so focus and open details stay put, and nothing is read out.
  $effect(() => {
    if (!visible || failed || !data?.docs.some((j) => j.state === "queued" || j.state === "running")) return;
    const timer = setTimeout(() => reads++, 5000);
    return () => clearTimeout(timer);
  });

  // Access lost while here (your own role, D19) takes the focused control with the table: the
  // heading gets it, not the whole page, as on Roles.
  let had = false;
  $effect(() => {
    if (had && !allowed) void tick().then(() => document.activeElement === document.body && heading?.focus());
    had = allowed;
  });

  /** A row that left the view (retried out of Failed) took focus with it: the next row that's
   * still here gets it, else the one before, else the heading. `ids` are the rows it was among. */
  function refocus(had: Element, ids: string[]) {
    if (had.isConnected || document.activeElement !== document.body) return;
    const row = (id: string) => document.getElementById(`job-${id}`);
    // Gone with it, its line still holds the cell that names the job: the row header, or the detail.
    const line = had.closest("tr")?.querySelector("[id^='job-']")?.id;
    const at = ids.findIndex((id) => line === `job-${id}` || line === `job-${id}-details`);
    const near = [...ids.slice(at + 1), ...ids.slice(0, Math.max(at, 0)).reverse()].map(row).find(Boolean);
    (near ?? heading)?.focus();
  }

  /** Puts the row the server answered where the job's old one was. */
  function swap(j: Job) {
    const i = data?.docs.findIndex((d) => d.id === j.id) ?? -1;
    if (data && i >= 0) data.docs[i] = j;
  }
  /** Focus back in job `id`'s row when the button that had it went; the heading if the row went too. */
  async function keep(id: string) {
    await tick();
    if (document.activeElement === document.body) (document.getElementById(`job-${id}`) ?? heading)?.focus();
  }
  /** After an action: its answer in place, then the counts and this view read once more. That
   * re-read also aborts a poll already on its way, whose rows predate the action. */
  function acted(j: Job) {
    swap(j);
    reads++;
  }
  const gone = (e: unknown) => e instanceof ApiError && e.status === 404;
  /** Why the server refused, in this admin's words; its own text only for a code this admin doesn't know. */
  function refused(e: unknown): Problem {
    const text = e instanceof ApiError && e.code ? refusalText(e.code) : undefined;
    return text ? { text, requestId: (e as ApiError).requestId } : errorText(e);
  }
  async function retry(job: Job) {
    if (retrying.has(job.id)) return;
    retrying.add(job.id);
    const k = key;
    [said, refusal] = ["", undefined];
    try {
      const j = await retryJob(job.id);
      if (k !== key) return void reads++; // the Admin moved on: the new view and counts, read after the change
      acted(j);
      said = t("jobs.done.retried");
      await keep(job.id);
    } catch (e) {
      if (k !== key) return void reads++;
      if (gone(e)) {
        said = t("jobs.gone");
        reads++;
        return void keep(job.id);
      }
      // A post that changed goes back to its post; a content type to Content types.
      const doc = job.document;
      refusal = !(e instanceof ApiError && e.code === "changed_since")
        ? refused(e)
        : SCHEMA_KINDS.includes(job.kind)
          ? { text: t("jobs.changedSinceType"), requestId: e.requestId, href: typesHref(), link: t("jobs.openTypes") }
          : { text: t("jobs.changedSince"), requestId: e.requestId, ...(doc && { href: docHref(doc.collection, doc.id), link: t("jobs.openPost") }) };
      await tick();
      refusalBox?.focus();
    } finally {
      retrying.delete(job.id);
    }
  }
  async function cancel() {
    if (!asking || cancelling) return;
    const { job } = asking;
    const k = key;
    [cancelling, cancelProblem, said] = [true, undefined, ""];
    try {
      const j = await cancelJob(job.id);
      asking = undefined;
      if (k !== key) return void reads++;
      acted(j);
      said = t("jobs.done.cancelled");
      await keep(job.id);
    } catch (e) {
      if (gone(e)) {
        asking = undefined;
        if (k !== key) return void reads++;
        said = t("jobs.gone");
        reads++;
        await keep(job.id);
      } else cancelProblem = refused(e);
    } finally {
      cancelling = false;
    }
  }

  const toggle = (id: string) => (opened.has(id) ? opened.delete(id) : opened.add(id));
  type Line = { job: Job; detail: boolean };
  const lines = $derived((data?.docs ?? []).flatMap((job): Line[] => [{ job, detail: false }, ...(opened.has(job.id) ? [{ job, detail: true }] : [])]));
  const names = $derived<Record<View, string>>({
    all: t("jobs.all"),
    queued: t("jobs.state.queued"),
    running: t("jobs.state.running"),
    failed: t("jobs.state.failed"),
    done: t("jobs.state.done"),
    cancelled: t("jobs.state.cancelled"),
  });
  const columns = $derived([
    { key: "what", label: t("jobs.col.what") },
    { key: "status", label: t("jobs.col.status") },
    { key: "when", label: t("jobs.col.when") },
    { key: "attempts", label: t("jobs.col.attempts") },
    { key: "by", label: t("jobs.col.by") },
  ]);
  // A kind from a newer server, asked for by address, still shows as chosen.
  const kinds = $derived(kind && !KINDS.includes(kind) ? [...KINDS, kind] : KINDS);
</script>

<svelte:head>
  <title>{t("nav.jobs")} · {t("app.title")}</title>
</svelte:head>

<main class="jobs">
  <!-- One heading for both, focusable, so a page that swaps to the refusal under you can put focus on it. -->
  <h1 tabindex="-1" bind:this={heading}>{t("nav.jobs")}</h1>
  {#if !allowed}
    <p>{t("jobs.noPermission")}</p>
    <p><a href={resolve("/")}>{t("nav.dashboard")}</a></p>
  {:else}
    <div class="bar">
      <nav aria-label={t("jobs.statusNav")}>
        <ul>
          {#each ["all", ...STATES] as View[] as s (s)}
            <li>
              <a data-sveltekit-reset="false" href={go({ state: s })} aria-current={view === s ? "page" : undefined}>
                {names[s]} ({counts[s] === undefined ? "…" : numbers.format(counts[s])})
              </a>
            </li>
          {/each}
        </ul>
      </nav>
      <div>
        <label for="jobs-kind">{t("jobs.kindFilter")}</label>
        <select id="jobs-kind" value={kind ?? ""} onchange={(e) => goto(go({ kind: e.currentTarget.value || undefined }), { reset: false })}>
          <option value="">{t("jobs.allKinds")}</option>
          {#each kinds as k (k)}<option value={k}>{kindLabel(k)}</option>{/each}
        </select>
      </div>
    </div>
    <LiveRegion text={said} />
    {#if refusal}
      <div tabindex="-1" bind:this={refusalBox}>
        <Banner text={refusal.text} requestId={refusal.requestId}>
          {#if refusal.href}<p><a href={refusal.href}>{refusal.link}</a></p>{/if}
        </Banner>
      </div>
    {/if}
    <!-- A failed poll keeps the rows, and focus with them (D5); only a first read has nothing to keep. -->
    {#if failed}
      <Banner text={failed.text} requestId={failed.requestId}>
        <button type="button" onclick={() => ((failed = undefined), reads++)}>{t("errors.retry")}</button>
      </Banner>
    {/if}
    {#if !data || !view}
      {#if !failed}<Skeleton label={t("app.loading")} rows={5} />{/if}
    {:else if !data.docs.length}
      <p>{!kind && view === "all" && !data.totalDocs ? t("jobs.empty") : t("jobs.noneHere")}</p>
    {:else}
      <Table label={t("nav.jobs")} caption={t("jobs.caption", { view: names[view] })} {columns} rows={lines} key={(l) => (l.detail ? `${l.job.id}:detail` : l.job.id)}>
        {#snippet row(l: Line)}
          <JobRow
            job={l.job}
            detail={l.detail}
            open={opened.has(l.job.id)}
            ontoggle={() => toggle(l.job.id)}
            onretry={() => retry(l.job)}
            oncancel={(opener) => ((cancelProblem = undefined), (asking = { job: l.job, opener }))}
          />
        {/snippet}
      </Table>
      <Pager total={data.totalDocs} page={at} {limit} limits={LIMITS} href={(p, l) => go({ page: p, limit: l })} />
    {/if}
  {/if}
  {#if asking}
    <Confirm
      title={t("jobs.cancelTitle")}
      action={t("jobs.cancelJob")}
      safe={t("jobs.keep")}
      safeFirst
      danger
      busy={cancelling}
      problem={cancelProblem}
      opener={asking.opener}
      onconfirm={cancel}
      oncancel={() => (asking = undefined)}
    >
      <p>{t("jobs.cancelBody")}</p>
    </Confirm>
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
  }
  h1 {
    margin: 0;
    font-size: 1.5rem;
  }
  .bar,
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: end;
    justify-content: space-between;
    margin: 1rem 0;
    padding: 0;
    list-style: none;
  }
  ul {
    gap: 0.25rem 1rem;
    justify-content: start;
    margin: 0;
  }
  [aria-current] {
    color: var(--c-text);
    font-weight: 600;
    text-decoration: none;
  }
  label {
    margin-top: 0;
  }
  /* Narrow: the header row goes and each row stacks, its cells named by column (spec D5). */
  @media (max-width: 40rem) {
    /* As .vh: clip-path alone leaves its overflow scrollable, and the page scrolls sideways. */
    .jobs :global(thead) {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    .jobs :global(tbody :is(tr, th, td)) {
      display: block;
      border: 0;
    }
    .jobs :global(tbody tr) {
      border-bottom: 1px solid var(--c-line);
    }
    .jobs :global([data-label])::before {
      content: attr(data-label) ": ";
    }
  }
</style>
