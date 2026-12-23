<script lang="ts">
  import "./text.ts";
  import { tick } from "svelte";
  import { ApiError } from "#lib/api/errors.ts";
  import { follow, type JobState } from "#lib/api/jobs.ts";
  import { t } from "#lib/i18n/t.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { topLevel } from "#lib/schema/title.ts";
  import { errorText, type SchemaEntry } from "#lib/session.svelte.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import { previewOf, queuedJob, refusalOf, type Preview } from "./changes.ts";
  import type { Draft } from "./draft.svelte.ts";
  import { refusalLines, reviewOf, type Line, type Review } from "./review.ts";
  import { Changed, confirmSave, createFlow, fingerprint, review, theirChanges, titlesFor, type Hooks } from "./save.ts";
  import StaleSchema from "./StaleSchema.svelte";
  import { startedAt } from "./text.ts";
  import { inSentence } from "./types.ts";

  // Review and save (D11, D12, D18). Mounted for as long as the builder is, so a queued change
  // is still followed after [Close]; leaving the builder stops the polling, not the job.
  let {
    draft,
    slug,
    world,
    name,
    onclose,
    onerrors,
    onsaved,
    onrunning,
    onentry,
  }: {
    draft: Draft;
    slug: string;
    world: SchemaEntry[];
    name: string;
    onclose: () => void;
    /** A 422's errors, for the builder's rows and summary. */
    onerrors: (errors: { path: string; message: string }[]) => void;
    onsaved: (text: string) => void;
    /** A queued change started or ended: the builder is read-only meanwhile. `saving` when it's
     * this draft's own save, which carries on after leaving. */
    onrunning: (running: boolean, saving?: boolean) => void;
    /** The stored entry the draft now stands on: the saved one, or theirs. */
    onentry: (entry: SchemaEntry) => void;
  } = $props();

  // No `preview` for a type not stored yet: its create is its own check (D15).
  type Reviewed = { is: "review"; preview?: Preview; review: Review; for: string };
  type View =
    | { is: "checking" | "saving" }
    | Reviewed
    | { is: "job"; documents?: number; state?: JobState }
    | { is: "queued"; id: string; state?: JobState; runAt?: string; done?: boolean }
    | { is: "stale"; theirs: SchemaEntry; changes: string }
    | { is: "failed"; lines: Line[]; requestId?: string };
  let view = $state<View>({ is: "checking" });
  let shown = $state(false);
  let box = $state<HTMLElement>();
  const stop = new AbortController();
  $effect(() => () => stop.abort());
  // The check or save in flight: a newer one drops its answer, and [Back] cancels it.
  let seq = 0;
  let current: AbortController | undefined;
  let jobbing = false;
  const noun = $derived.by(() => {
    const { singular, plural } = labelOf(draft.schema);
    return { singular: inSentence(singular), plural: inSentence(plural) };
  });
  const MARKS: Record<Line["mark"], string> = { removed: "✕", renamed: "↻", invalid: "!", retargeted: "⇄", added: "+", layout: "⋯", settings: "⚙", index: "⚡" };

  /** Draws `v`, opening the dialog when `open` (an answer the person must see, even after
   * [Close]); a new state takes focus to its first choice, as its old buttons are gone. */
  async function show(v: View, open = false) {
    view = v;
    if (open) shown = true;
    await tick();
    // `[data-focus]` first, wherever it is: one selector list would take the first button.
    (box?.querySelector<HTMLElement>("[data-focus]") ?? box?.querySelector<HTMLElement>("button"))?.focus();
  }

  function close() {
    shown = false;
    onclose();
  }

  /** [Back] while checking: that answer is no longer wanted. */
  function cancel() {
    current?.abort();
    seq++;
    close();
  }

  function begin() {
    current?.abort();
    current = new AbortController();
    return { n: ++seq, signal: AbortSignal.any([stop.signal, current.signal]) };
  }

  /** Follows a job's start and states, telling the builder while one runs. */
  function hooks(n: number, signal: AbortSignal, documents?: number, saving = false): Hooks {
    return {
      world,
      signal,
      onJob: () => {
        jobbing = true;
        onrunning(true, saving);
        if (n === seq) void show({ is: "job", documents });
      },
      onState: (s, job) => {
        if (n !== seq || (view.is !== "job" && view.is !== "queued")) return;
        view.state = s;
        if (view.is === "queued") view.runAt = job.runAt;
      },
    };
  }
  function settled() {
    if (jobbing) onrunning((jobbing = false));
  }

  const ctx = (titles: Map<string, string>) => ({ draft: draft.schema, baseline: draft.baseline ?? draft.schema, titles, schemas: world.map((e) => e.schema) });

  export function start() {
    if (shown) return;
    shown = true;
    // A review that ended after [Close], still of this draft, needs no second scan.
    if (view.is === "review" && view.for === fingerprint(draft)) void show(view);
    else void check();
  }

  async function check() {
    const { n, signal } = begin();
    void show({ is: "checking" });
    try {
      const r = await review(draft, slug, hooks(n, signal));
      // A review that ran as a job may end after [Close]: it opens again to say it's ready.
      const viaJob = jobbing;
      settled();
      if (n !== seq) return;
      // The builder already shows what its own checks refuse.
      if ("errors" in r) return close();
      if ("creates" in r) {
        const review = { touching: [], safe: [{ mark: "added" as const, text: r.creates }], parts: [], primary: t("builder.create.primary", { name }), confirm: false };
        return void show({ is: "review", review, for: fingerprint(draft) });
      }
      // The fingerprint is taken at the answer, not the send: the builder is locked or behind
      // this modal meanwhile, so the draft can't have changed in between.
      void show({ is: "review", preview: r.preview, review: reviewOf(r.preview, ctx(r.titles)), for: fingerprint(draft) }, viaJob);
    } catch (e) {
      settled();
      if (n === seq) await refused(e, n, signal);
    }
  }

  async function save(v: Reviewed) {
    // Only ever the draft this review was of, with its confirm (R18).
    if (v.for !== fingerprint(draft)) return void check();
    const { n, signal } = begin();
    void show({ is: "saving" });
    try {
      const h = hooks(n, signal, v.preview?.documents, true);
      const entry = v.preview ? await confirmSave(draft, slug, v.preview, h) : await createFlow(draft, h);
      settled();
      onentry(entry);
      const saved = t("builder.review.saved", { name, count: topLevel(entry.schema.fields).length });
      onsaved(entry.indexesPending ? `${saved} ${t("builder.review.indexesPending")}` : saved);
      close();
    } catch (e) {
      settled();
      if (n === seq) await refused(e, n, signal);
    }
  }

  async function refused(e: unknown, n: number, signal: AbortSignal) {
    if (signal.aborted) return;
    if (e instanceof Changed) return show({ is: "stale", theirs: e.theirs, changes: theirChanges(draft.baseline ?? draft.schema, e.theirs.schema) }, true);
    const code = refusalOf(e);
    // Content changed between the review and the save: ask again over what's there now (R18).
    const preview = previewOf(e) as Preview | undefined;
    if (preview?.diff) {
      const titles = await titlesFor(draft, slug, preview, signal).catch(() => new Map<string, string>());
      if (n === seq) void show({ is: "review", preview, review: reviewOf(preview, ctx(titles)), for: fingerprint(draft) }, true);
      return;
    }
    const id = queuedJob(e);
    if (id) {
      void show({ is: "queued", id }, true);
      jobbing = true;
      onrunning(true);
      await follow(id, { signal, onState: hooks(n, signal).onState }).catch(() => {});
      if (signal.aborted) return;
      settled();
      if (view.is === "queued") void show({ ...view, state: "done", done: true }, true);
      return;
    }
    if (e instanceof ApiError && e.status === 404) return close(); // the model-changed banner says it
    if (e instanceof ApiError && e.status === 422 && code !== "duplicates" && e.errors.length) {
      onerrors(e.errors);
      return close();
    }
    const said = e instanceof ApiError && (code === "duplicates" || code === "drafts" || e.status === 409);
    const { text, requestId } = errorText(e);
    void show({ is: "failed", lines: said ? refusalLines(e, ctx(new Map())) : [{ mark: "invalid", text }], requestId: said ? undefined : requestId }, true);
  }

  function mine(theirs: SchemaEntry) {
    // Their schema becomes the baseline, so what they added reviews as a removal (D18).
    draft.adopt(theirs);
    onentry(theirs);
    void check();
  }
</script>

{#snippet lines(list: Line[])}
  <ul>
    {#each list as line, i (i)}
      <li>
        <span class="mark {line.mark}" aria-hidden="true">{MARKS[line.mark]}</span>
        <div>
          {line.text}
          {#if line.examples?.length}
            <ul class="examples">
              <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- review.ts builds it with nav.ts's resolve() -->
              {#each line.examples as x (x.id)}<li><a href={x.href} target="_blank" rel="noopener">{x.title}</a></li>{/each}
            </ul>
          {/if}
          <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- review.ts builds it with nav.ts's resolve() -->
          {#if line.link}<a href={line.link.href} target="_blank" rel="noopener">{line.link.text}</a>{/if}
        </div>
      </li>
    {/each}
  </ul>
{/snippet}

{#snippet sections(r: Review)}
  {#if r.touching.length}<h3>{t("builder.review.touching")}</h3>{@render lines(r.touching)}{/if}
  {#if r.safe.length}<h3>{t("builder.review.safe")}</h3>{@render lines(r.safe)}{/if}
  {#each r.parts as part, i (i)}
    <section>
      <h3>{part.heading}</h3>
      {@render sections(part.review)}
    </section>
  {/each}
{/snippet}

{#if shown}
  <Dialog title={t("builder.review.title", { name })} wide>
    <div bind:this={box}>
      {#if view.is === "checking" || view.is === "saving"}
        <p role="status">{view.is === "checking" ? t("builder.review.checking") : t("builder.review.saving")}</p>
        <!-- A save already sent can't be taken back, so only a check offers the way out. -->
        {#if view.is === "checking"}<div class="buttons"><button type="button" onclick={cancel}>{t("builder.review.back")}</button></div>{/if}
      {:else if view.is === "review"}
        {@const v = view}
        <!-- Its own scroll box keeps the buttons in view. It often holds no control, so it takes
             focus itself, for keyboard scrolling (tokens.css draws the focus ring). -->
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <div class="body" role="region" aria-label={t("builder.review.lines")} tabindex="0">{@render sections(view.review)}</div>
        <div class="buttons">
          <button type="button" onclick={close}>{t("builder.review.back")}</button>
          <!-- Not when the lines already say the save would be refused. -->
          {#if !view.review.refused}<button type="button" class="primary" onclick={() => save(v)}>{view.review.primary}</button>{/if}
        </div>
      {:else if view.is === "job" || view.is === "queued"}
        <p>
          {view.is === "queued"
            ? view.runAt
              ? t("builder.review.queued", { name, time: startedAt(view.runAt) })
              : t("builder.review.queuedNow", { name })
            : view.documents === undefined
              ? t("builder.review.big")
              : t("builder.review.bigCount", { count: view.documents, ...noun })}
        </p>
        <p class="state" role="status">{!view.state
            ? ""
            : view.state === "queued"
              ? t("builder.review.state.queued")
              : view.is === "queued" && view.done
                ? t("builder.review.state.done")
                : t("builder.review.state.running")}</p>
        <div class="buttons">
          {#if view.is === "queued" && view.done}
            <button type="button" class="primary" onclick={check}>{t("builder.review.again")}</button>
          {:else}
            <button type="button" onclick={close}>{t("builder.review.close")}</button>
          {/if}
        </div>
      {:else if view.is === "stale"}
        {@const theirs = view.theirs}
        <StaleSchema
          {name}
          changes={view.changes}
          onreload={() => {
            const entry = $state.snapshot(theirs) as SchemaEntry;
            draft.rebase(entry);
            onentry(entry);
            close();
          }}
          onmine={() => mine($state.snapshot(theirs) as SchemaEntry)}
        />
      {:else if view.is === "failed"}
        <div role="alert">
          {@render lines(view.lines)}
          {#if view.requestId}<p class="state">{t("errors.requestId", { id: view.requestId })}</p>{/if}
        </div>
        <div class="buttons">
          <button type="button" onclick={close}>{t("builder.review.back")}</button>
          <button type="button" class="primary" onclick={check}>{t("builder.review.again")}</button>
        </div>
      {/if}
    </div>
  </Dialog>
{/if}

<style>
  .body {
    max-height: min(60vh, 36rem);
    overflow-y: auto;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .state {
    margin-top: 0.5rem;
    color: var(--c-muted);
  }
  h3 {
    margin: 1rem 0 0.25rem;
    font-size: 0.9375rem;
    overflow-wrap: anywhere;
  }
  h3:first-child {
    margin-top: 0;
  }
  section {
    padding-left: 0.75rem;
    border-left: 2px solid var(--c-line);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    gap: 0.5rem;
    padding: 0.25rem 0;
    overflow-wrap: anywhere;
  }
  li > div {
    min-width: 0;
  }
  .mark {
    flex: none;
    width: 1.25rem;
    text-align: center;
    color: var(--c-muted);
  }
  .mark.removed,
  .mark.invalid {
    color: var(--c-danger);
  }
  .mark.added,
  .mark.renamed {
    color: var(--c-accent);
  }
  .examples {
    padding-left: 0.5rem;
  }
  .examples li {
    padding: 0;
  }
  a {
    display: inline-block;
    min-height: 24px;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
