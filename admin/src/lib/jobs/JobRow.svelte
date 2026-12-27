<script lang="ts">
  // One job's cells in the Tools › Jobs table (spec D2), or with `detail` its disclosure row:
  // why it failed, the field errors the viewer may see, and its attempts.
  import "./text.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { LOCALE, t } from "#lib/i18n/t.ts";
  import { docHref } from "#lib/nav.ts";
  import type { Job } from "./api.ts";
  import { errorText, kindLabel } from "./labels.ts";

  let { job, detail = false, open = false, ontoggle }: { job: Job; detail?: boolean; open?: boolean; ontoggle?: () => void } = $props();

  // The cleanup sweep's never-give-up job carries i32::MAX attempts: no ceiling worth showing.
  const ENDLESS = 2147483647;
  const id = $derived(`job-${job.id}-details`);
  const name = $derived([kindLabel(job.kind), job.document?.title].filter(Boolean).join(" "));

  /** "9:00 AM" today, "Dec 24, 9:00 AM" any other day. */
  function at(iso: string): string {
    const d = new Date(iso);
    const today = d.toDateString() === new Date().toDateString();
    return d.toLocaleString(LOCALE, today ? { hour: "numeric", minute: "2-digit" } : { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  }
  const states = { queued: () => t("jobs.state.queued"), running: () => t("jobs.state.running"), failed: () => t("jobs.state.failed"), done: () => t("jobs.state.done"), cancelled: () => t("jobs.state.cancelled") };
  const when = $derived.by(() => {
    const done = job.finishedAt ?? job.runAt;
    switch (job.state) {
      case "queued":
        return t("jobs.when.queued", { time: at(job.runAt) });
      case "running":
        return t("jobs.when.running", { time: at(job.runAt) });
      case "failed":
        return t("jobs.when.failed", { ago: ago(done) });
      case "done":
        return t("jobs.when.done", { ago: ago(done) });
      default:
        return t("jobs.when.cancelled", { ago: ago(done) });
    }
  });
</script>

{#if detail}
  {@const problem = job.error?.problem}
  <td colspan="5" {id} class="detail">
    {#if job.error}<p>{errorText(job.error.code)}</p>{/if}
    {#if problem?.errors?.length}
      <ul>
        {#each problem.errors as e, i (i)}<li>{t("jobs.fieldError", { path: e.path, message: e.message })}</li>{/each}
      </ul>
    {/if}
    {#if problem?.hiddenErrors}<p>{t("jobs.hiddenErrors", { count: problem.hiddenErrors })}</p>{/if}
    {#if job.state === "queued"}
      <p class="muted">{t("jobs.attempt.retry", { attempts: job.attempts, time: at(job.runAt) })}</p>
    {:else if job.state === "failed"}
      <p class="muted">{t("jobs.attempt.gaveUp", { attempts: job.attempts })}</p>
    {/if}
  </td>
{:else}
  <th scope="row" data-label={t("jobs.col.what")}>
    <span class="kind">{kindLabel(job.kind)}</span>
    {#if job.document?.title}<a href={docHref(job.document.collection, job.document.id)}>{job.document.title}</a>{/if}
    {#if job.error}
      <div class="actions">
        <button type="button" class="link" aria-expanded={open} aria-controls={id} onclick={ontoggle}>{t("jobs.details")} <span class="vh">{name}</span></button>
      </div>
    {/if}
  </th>
  <td data-label={t("jobs.col.status")}><span class="state {job.state}">{states[job.state]()}</span></td>
  <td data-label={t("jobs.col.when")}>{when}</td>
  <td data-label={t("jobs.col.attempts")}>{job.maxAttempts >= ENDLESS ? job.attempts : t("jobs.attempts", { attempts: job.attempts, max: job.maxAttempts })}</td>
  <td data-label={t("jobs.col.by")} class:muted={!job.createdBy}>{job.createdBy?.email ?? t("jobs.byServer")}</td>
{/if}

<style>
  th {
    min-width: 12rem;
    overflow-wrap: anywhere;
  }
  .kind {
    display: block;
  }
  th a {
    font-weight: 400;
  }
  .muted {
    color: var(--c-muted);
  }
  /* The state in words, its colour a second cue only; failed carries the weight. */
  .state {
    white-space: nowrap;
  }
  .state::before {
    content: "";
    display: inline-block;
    width: 0.5rem;
    height: 0.5rem;
    margin-right: 0.375rem;
    border-radius: 50%;
    background: var(--c-border);
    vertical-align: 0.0625rem;
  }
  .running::before {
    background: var(--c-accent);
  }
  .done::before {
    background: var(--c-ok);
  }
  .failed {
    color: var(--c-danger);
    font-weight: 600;
  }
  .failed::before {
    background: var(--c-danger);
  }
  .actions {
    margin-top: 0.25rem;
    font-size: 0.875rem;
    font-weight: 400;
  }
  .link {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  .detail {
    background: var(--c-accent-soft);
    box-shadow: inset 3px 0 var(--c-danger);
  }
  .detail p,
  .detail ul {
    margin: 0 0 0.5rem;
  }
  .detail :last-child {
    margin-bottom: 0;
  }
  /* Row actions show on hover and on focus within the row, and always on a narrow screen. */
  @media (min-width: 960px) and (hover: hover) {
    :global(tr):not(:hover):not(:focus-within) .actions {
      opacity: 0;
    }
  }
  /* Narrow: each row stacks its cells, each named by its column (spec D5). */
  @media (max-width: 40rem) {
    th,
    td:not(.detail) {
      display: block;
      min-width: 0;
      border: 0 !important;
    }
    td:not(.detail)::before {
      content: attr(data-label) ": ";
      color: var(--c-muted);
    }
  }
</style>
