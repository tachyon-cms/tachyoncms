<script lang="ts">
  import { onMount, type Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { errorText, loadSession, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import { andList, applyStarter, templateName, type StarterResult, type StepState } from "./starter.ts";
  import type { Template } from "./templates.ts";

  // Applies `template` as soon as it's shown, entry by entry, then reloads the schemas so the
  // sidebar has the new collections. `existing` is the install's schemas: a template clashing
  // with them is refused whole (R23). `children` is what to offer once it has ended.
  let {
    template,
    existing,
    onended,
    children,
  }: { template: Template; existing?: SchemaEntry[]; onended?: (r: StarterResult) => void; children?: Snippet<[StarterResult]> } = $props();

  // Fixed for the component's life: a new template is a new starter, and every try of this run
  // checks clashes against the schemas from before it began, never ones it made itself.
  // svelte-ignore state_referenced_locally
  const [{ entries, id }, before] = [template, existing];
  const name = templateName(id);
  const done = { blog: t("starter.done.blog"), business: t("starter.done.business"), docs: t("starter.done.docs") }[id];
  const label = (slug: string) => labelOf(entries.find((e) => e.slug === slug) ?? { slug, fields: [] }).plural;
  let states = $state<Record<string, StepState>>(Object.fromEntries(entries.map((e) => [e.slug, "waiting"])));
  let result = $state<StarterResult>();
  let problem = $state<Problem>();
  const words: Record<StepState, () => string> = {
    waiting: () => t("starter.state.waiting"),
    working: () => t("starter.state.working"),
    made: () => t("starter.state.made"),
    skipped: () => t("starter.state.skipped"),
    failed: () => t("starter.state.failed"),
    stopped: () => t("starter.state.stopped"),
  };

  let list = $state<HTMLElement>();
  // What a screen reader hears: each entry as it's sent, then how it ended.
  // Set before the first request, so the first entry is heard too.
  let said = $state(t("starter.adding", { label: label(entries[0].slug) }));
  // Leaving mid-apply sends nothing more and reports nothing.
  const leaving = new AbortController();
  // The reload of the schemas after it, which can fail even when every entry was made.
  let reloadProblem = $state<Problem>();

  // `resume` is the try before: what it made or skipped isn't sent again.
  async function run(resume?: StarterResult) {
    const r = await applyStarter(
      entries,
      (slug, state) => {
        states[slug] = state;
        if (state === "working") said = t("starter.adding", { label: label(slug) });
      },
      { signal: leaving.signal, existing: before, resume },
    );
    if (r.refused) {
      for (const slug in states) states[slug] = "stopped";
      problem = { text: t("starter.refused", { name, list: andList(r.refused) }) };
      result = r;
      said = "";
      onended?.(r);
      return;
    }
    if (r.aborted) {
      // Gone from the screen, but what was made still belongs in the menu.
      void loadSession().catch(() => {});
      return;
    }
    for (const slug in states) if (states[slug] === "waiting") states[slug] = "stopped";
    try {
      await loadSession();
    } catch (e) {
      // What was made is made; the sidebar catches up on the next page load.
      reloadProblem = errorText(e);
    }
    if (leaving.signal.aborted) return;
    if (r.error) {
      // A refused schema's reasons are in its field errors; the title alone says only "invalid".
      const reasons = r.error.errors.map((e) => (e.path ? `${e.path}: ${e.message}` : e.message)).join("; ");
      const { text, requestId } = errorText(r.error);
      problem = { text: t("starter.failed", { label: label(r.failed!), message: r.error.detail || reasons || text }), requestId };
    }
    result = r;
    // A failure is the alert Banner's to say; saying it here too would read it twice.
    said = r.error ? "" : done;
    onended?.(r);
  }

  // Try again continues this run: what it made isn't sent again, nor seen as a clash.
  function retry() {
    const last = result!;
    result = undefined;
    problem = undefined;
    reloadProblem = undefined;
    for (const slug in states) if (!last.made.includes(slug) && !last.skipped.includes(slug)) states[slug] = "waiting";
    // The button that started it is gone.
    list?.focus();
    void run(last);
  }

  onMount(() => {
    // The button that started it is gone, so focus lands here rather than on the page.
    list?.focus();
    void run();
    return () => leaving.abort();
  });
</script>

<div class="starter">
  <p class="vh" role="status">{said}</p>
  <ol aria-label={t("starter.progress", { name })} aria-busy={!result} tabindex="-1" bind:this={list}>
    {#each entries as entry (entry.slug)}
      {@const state = states[entry.slug]}
      <li class={state}>
        <span class="mark" aria-hidden="true"></span>
        <span class="name">{label(entry.slug)}</span>
        <span class="state">{words[state]()}</span>
      </li>
    {/each}
  </ol>
  {#if result}
    <div class="end">
      {#if problem}
        <Banner text={problem.text} requestId={problem.requestId} />
      {:else}
        <p class="done">{done}</p>
      {/if}
      {#if reloadProblem && !problem}
        <Banner text={reloadProblem.text} requestId={reloadProblem.requestId} />
      {/if}
      {#if result.skipped.length}
        <p>{t("starter.skipped", { count: result.skipped.length, list: result.skipped.map(label).join(", ") })}</p>
      {/if}
      {#if result.error}<button type="button" class="retry" onclick={retry}>{t("errors.retry")}</button>{/if}
      {@render children?.(result)}
    </div>
  {/if}
</div>

<style>
  ol {
    margin: 1rem 0;
    padding: 0;
    list-style: none;
    border: 1px solid var(--c-line);
    border-radius: 6px;
  }
  li {
    display: flex;
    align-items: center;
    gap: 0.75rem;
    padding: 0.5rem 0.75rem;
    min-height: 1.5rem;
  }
  li + li {
    border-top: 1px solid var(--c-line);
  }
  .name {
    flex: 1;
    font-weight: 600;
  }
  .state {
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  /* The mark repeats the state's words in shape, so colour is never the only cue. */
  .mark {
    flex: none;
    box-sizing: border-box;
    width: 0.875rem;
    height: 0.875rem;
    border: 2px solid var(--c-border);
    border-radius: 50%;
  }
  .working .mark {
    border-color: var(--c-accent);
    border-right-color: transparent;
    animation: turn 0.8s linear infinite;
  }
  .made .mark {
    border-color: var(--c-ok);
    background: var(--c-ok);
  }
  .made .state {
    color: var(--c-ok);
  }
  .skipped .mark {
    border-style: dashed;
  }
  .failed .mark {
    border-color: var(--c-danger);
    border-radius: 2px;
  }
  .failed .state {
    color: var(--c-danger);
  }
  @keyframes turn {
    to {
      transform: rotate(1turn);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .working .mark {
      animation: none;
    }
  }
  ol {
    outline-offset: 2px;
  }
  .end p {
    margin: 0 0 0.75rem;
  }
  .retry {
    margin-bottom: 0.75rem;
  }
  .done {
    color: var(--c-ok);
    font-weight: 600;
  }
</style>
