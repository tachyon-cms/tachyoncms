<script lang="ts">
  import { onMount, type Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { errorText, loadSession, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import { applyStarter, BLOG, type StarterResult, type StepState } from "./starter.ts";

  // Applies the Blog starter as soon as it's shown, entry by entry, then reloads the schemas so
  // the sidebar has the new collections. `children` is what to offer once it has ended.
  let { onended, children }: { onended?: (r: StarterResult) => void; children?: Snippet<[StarterResult]> } = $props();

  const label = (slug: string) => labelOf(BLOG.find((e) => e.slug === slug) ?? { slug, fields: [] }).plural;
  let states = $state<Record<string, StepState>>(Object.fromEntries(BLOG.map((e) => [e.slug, "waiting"])));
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
  let said = $state(t("starter.adding", { label: label(BLOG[0].slug) }));
  // Leaving mid-apply sends nothing more and reports nothing.
  const leaving = new AbortController();
  // The reload of the schemas after it, which can fail even when every entry was made.
  let reloadProblem = $state<Problem>();

  async function run() {
    const r = await applyStarter(
      BLOG,
      (slug, state) => {
        states[slug] = state;
        if (state === "working") said = t("starter.adding", { label: label(slug) });
      },
      { signal: leaving.signal },
    );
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
    said = r.error ? "" : t("starter.done");
    onended?.(r);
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
  <ol aria-label={t("starter.progress")} aria-busy={!result} tabindex="-1" bind:this={list}>
    {#each BLOG as entry (entry.slug)}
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
        <p class="done">{t("starter.done")}</p>
      {/if}
      {#if reloadProblem && !problem}
        <Banner text={reloadProblem.text} requestId={reloadProblem.requestId} />
      {/if}
      {#if result.skipped.length}
        <p>{t("starter.skipped", { count: result.skipped.length, list: result.skipped.map(label).join(", ") })}</p>
      {/if}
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
  .done {
    color: var(--c-ok);
    font-weight: 600;
  }
</style>
