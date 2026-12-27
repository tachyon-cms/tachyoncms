<script lang="ts">
  // One job's cells in the Tools › Jobs table (spec D2), or with `detail` its disclosure row:
  // why it failed, the field errors the viewer may see, and its attempts. Retry and Cancel only
  // say they were pressed; the page does the rest.
  import "./text.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { LOCALE, t } from "#lib/i18n/t.ts";
  import { docHref } from "#lib/nav.ts";
  import type { Job } from "./api.ts";
  import { jobErrorText, kindLabel } from "./labels.ts";

  let {
    job,
    detail = false,
    open = false,
    ontoggle,
    onretry,
    oncancel,
  }: { job: Job; detail?: boolean; open?: boolean; ontoggle?: () => void; onretry?: () => void; oncancel?: (b: HTMLElement) => void } = $props();

  // The cleanup sweep's never-give-up job carries i32::MAX attempts: no ceiling worth showing.
  const ENDLESS = 2147483647;
  const id = $derived(`job-${job.id}-details`);
  // The server's flags, and only in the state each is for.
  const retry = $derived(job.canRetry && job.state === "failed");
  const cancel = $derived(job.canCancel && job.state === "queued");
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
      // The row has no start time, and runAt is only when it was due.
      case "running":
        return t("jobs.state.running");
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
    {#if job.error}<p>{jobErrorText(job.error.code)}</p>{/if}
    {#if problem?.errors?.length}
      <ul>
        {#each problem.errors as e, i (i)}<li>{t("jobs.fieldError", { path: e.path, message: e.message })}</li>{/each}
      </ul>
    {/if}
    {#if problem?.hiddenErrors}<p>{t("jobs.hiddenErrors", { count: problem.hiddenErrors })}</p>{/if}
    <!-- A deferral gives its attempt back: attempts 0 means nothing has failed yet. -->
    {#if job.state === "queued"}
      <p>{job.attempts > 0 ? t("jobs.attempt.retry", { attempts: job.attempts, time: at(job.runAt) }) : t("jobs.attempt.waiting", { time: at(job.runAt) })}</p>
    {:else if job.state === "failed"}
      <p>{t("jobs.attempt.gaveUp", { attempts: job.attempts })}</p>
    {/if}
  </td>
{:else}
  <!-- Focusable by script: after Retry or Cancel the button pressed is gone, and focus stays in the row. -->
  <th scope="row" id="job-{job.id}" tabindex="-1">
    <div>{kindLabel(job.kind)}</div>
    {#if job.document?.title}<a href={docHref(job.document.collection, job.document.id)}>{job.document.title}</a>{/if}
    {#if job.error || retry || cancel}
      <div class="row-actions">
        {#if retry}<button type="button" onclick={onretry}>{t("jobs.retry")} <span class="vh">{name}</span></button>{/if}
        {#if cancel}<button type="button" onclick={(e) => oncancel?.(e.currentTarget)}>{t("jobs.cancel")} <span class="vh">{name}</span></button>{/if}
        {#if job.error}<button type="button" aria-expanded={open} aria-controls={id} onclick={ontoggle}>{t("jobs.details")} <span class="vh">{name}</span></button>{/if}
      </div>
    {/if}
  </th>
  <td data-label={t("jobs.col.status")} class:failed={job.state === "failed"}>{states[job.state]()}</td>
  <td data-label={t("jobs.col.when")}>{when}</td>
  <td data-label={t("jobs.col.attempts")}>{job.maxAttempts >= ENDLESS ? job.attempts : t("jobs.attempts", { attempts: job.attempts, max: job.maxAttempts })}</td>
  <!-- No creator: a system job, or a user since removed; the server can't tell which. -->
  <td data-label={t("jobs.col.by")}>{#if job.createdBy}{job.createdBy.email}{:else}<span aria-hidden="true">—</span><span class="vh">{t("jobs.byNone")}</span>{/if}</td>
{/if}

<style>
  .failed {
    color: var(--c-danger);
    font-weight: 600;
  }
  .detail {
    background: var(--c-accent-soft);
  }
  /* Row actions show on hover and on focus within the row. Hidden, they take no click. With any
     touch screen, or on a narrow one, they always show: a tap's :hover can land before its hit test. */
  @media (min-width: 960px) and (hover: hover) and (not (any-pointer: coarse)) {
    :global(tr):not(:hover):not(:focus-within) .row-actions {
      opacity: 0;
      pointer-events: none;
    }
  }
</style>
