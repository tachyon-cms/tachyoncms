<script lang="ts">
  // Tools › Jobs (spec D2, D5): background work, newest first, so whoever manages users can see
  // what failed. Without the users ability it's the users routes' refusal, and nothing is fetched.
  import "#lib/jobs/text.ts";
  import { goto } from "$app/navigation";
  import { resolve } from "$app/paths";
  import { page } from "$app/state";
  import { SvelteSet } from "svelte/reactivity";
  import { t } from "#lib/i18n/t.ts";
  import { countJobs, listJobs, type Job, type JobPage, type JobState } from "#lib/jobs/api.ts";
  import JobRow from "#lib/jobs/JobRow.svelte";
  import { KINDS, kindLabel } from "#lib/jobs/labels.ts";
  import { errorText, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Pager from "#lib/ui/Pager.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import Table from "#lib/ui/Table.svelte";
  import NoUsers from "#lib/users/NoUsers.svelte";

  type View = "all" | JobState;
  const STATES: JobState[] = ["queued", "running", "failed", "done", "cancelled"];
  const LIMITS = [20, 50, 100];
  const WEEK = 7 * 24 * 60 * 60 * 1000;
  const numbers = new Intl.NumberFormat("en");

  const allowed = $derived(!!session.access?.users);
  const params = $derived(page.url.searchParams);
  const asked = $derived(params.get("state"));
  const kind = $derived(params.get("kind") || undefined);
  const at = $derived(Math.max(1, Number(params.get("page")) || 1));
  const limit = $derived(LIMITS.includes(Number(params.get("limit"))) ? Number(params.get("limit")) : LIMITS[0]);
  // No state asked for: Failed when anything failed in the last 7 days, else All (D2).
  let recent = $state<boolean>();
  const view = $derived<View | undefined>(
    asked === "all" || STATES.includes(asked as JobState) ? (asked as View) : recent === undefined ? undefined : recent ? "failed" : "all",
  );
  let counts = $state<Partial<Record<View, number>>>({});
  let data = $state<JobPage>();
  let failed = $state<Problem>();
  // Bumped by Try again and by each poll, so the counts and the page are read again.
  let reads = $state(0);
  const opened = new SvelteSet<string>();
  let visible = $state(document.visibilityState !== "hidden");

  /** This screen's address with `over` applied; a new view or kind starts at page 1. */
  function go(over: { state?: View; kind?: string; page?: number; limit?: number }): ReturnType<typeof resolve> {
    const state = "state" in over ? over.state : (asked ?? undefined);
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
    const ctl = new AbortController();
    listJobs({ state: view === "all" ? undefined : view, kind, page: at, limit }, ctl.signal).then(
      (p) => ([data, failed] = [p, undefined]),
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
  {#if !allowed}
    <NoUsers ownAccount={false} heading={t("nav.jobs")} />
  {:else}
    <h1>{t("nav.jobs")}</h1>
    <div class="bar">
      <nav aria-label={t("jobs.statusNav")}>
        <ul>
          {#each ["all", ...STATES] as View[] as s (s)}
            <li>
              <a data-sveltekit-reset="false" href={go({ state: s })} aria-current={view === s ? "page" : undefined}>
                {names[s]}
                <span class="count">({counts[s] === undefined ? "…" : numbers.format(counts[s])})</span>
              </a>
            </li>
          {/each}
        </ul>
      </nav>
      <div class="kind">
        <label for="jobs-kind">{t("jobs.kindFilter")}</label>
        <select id="jobs-kind" value={kind ?? ""} onchange={(e) => goto(go({ kind: e.currentTarget.value || undefined }), { reset: false })}>
          <option value="">{t("jobs.allKinds")}</option>
          {#each kinds as k (k)}<option value={k}>{kindLabel(k)}</option>{/each}
        </select>
      </div>
    </div>
    {#if failed}
      <Banner text={failed.text} requestId={failed.requestId}>
        <button type="button" onclick={() => ((failed = undefined), reads++)}>{t("errors.retry")}</button>
      </Banner>
    {:else if !data || !view}
      <Skeleton label={t("app.loading")} rows={5} />
    {:else if !data.docs.length}
      <p class="empty">{counts.all === 0 ? t("jobs.empty") : t("jobs.noneHere")}</p>
    {:else}
      <Table label={t("nav.jobs")} caption={t("jobs.caption", { view: names[view] })} {columns} rows={lines} key={(l) => (l.detail ? `${l.job.id}:detail` : l.job.id)}>
        {#snippet row(l: Line)}
          <JobRow job={l.job} detail={l.detail} open={opened.has(l.job.id)} ontoggle={() => toggle(l.job.id)} />
        {/snippet}
      </Table>
      <Pager total={data.totalDocs} page={at} {limit} limits={LIMITS} href={(p, l) => go({ page: p, limit: l })} />
    {/if}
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
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: center;
    justify-content: space-between;
    margin: 1rem 0;
  }
  nav ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 1rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  nav a {
    display: inline-flex;
    gap: 0.25rem;
    align-items: center;
    min-height: 1.5rem;
  }
  nav a[aria-current="page"] {
    color: var(--c-text);
    font-weight: 600;
    text-decoration: none;
  }
  .count {
    color: var(--c-muted);
  }
  .kind {
    display: flex;
    gap: 0.5rem;
    align-items: center;
  }
  .kind label {
    margin: 0;
  }
  .kind select {
    width: auto;
    max-width: 100%;
  }
  .empty {
    margin: 0;
    padding: 2rem 1rem;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
    text-align: center;
  }
  /* Narrow: the table's header row goes (each cell names its column), rows stack (spec D5). */
  @media (max-width: 40rem) {
    .jobs :global(thead) {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    .jobs :global(tbody tr) {
      display: block;
      border-bottom: 1px solid var(--c-line);
    }
    .jobs :global(tbody td.detail) {
      display: block;
    }
  }
</style>
