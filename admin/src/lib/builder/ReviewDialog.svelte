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
  import { Changed, confirmSave, review, theirChanges, titlesFor, type Hooks } from "./save.ts";
  import StaleSchema from "./StaleSchema.svelte";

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
  }: {
    draft: Draft;
    slug: string;
    world: SchemaEntry[];
    name: string;
    onclose: () => void;
    /** A 422's errors, for the builder's rows and summary. */
    onerrors: (errors: { path: string; message: string }[]) => void;
    onsaved: (text: string) => void;
    /** A queued change started or ended: the builder is read-only meanwhile. */
    onrunning: (running: boolean) => void;
  } = $props();

  type View =
    | { is: "checking" | "saving" }
    | { is: "review"; preview: Preview; review: Review }
    | { is: "job"; documents?: number; state?: JobState }
    | { is: "queued"; id: string; state?: JobState; done?: boolean }
    | { is: "stale"; theirs: SchemaEntry; changes: string }
    | { is: "failed"; lines: Line[] };
  let view = $state<View>({ is: "checking" });
  let shown = $state(false);
  let box = $state<HTMLElement>();
  const stop = new AbortController();
  $effect(() => () => stop.abort());
  const { singular, plural } = $derived(labelOf(draft.schema));
  const MARKS: Record<Line["mark"], string> = { removed: "✕", renamed: "↻", invalid: "!", retargeted: "⇄", added: "+", layout: "⋯", settings: "⚙", index: "⚡" };

  // Each new state takes focus to its first choice, as its old buttons are gone.
  async function show(v: View) {
    view = v;
    await tick();
    box?.querySelector<HTMLElement>("[data-focus], button")?.focus();
  }

  function close() {
    shown = false;
    onclose();
  }

  /** Follows a job's start and states, telling the builder while one runs. */
  function hooks(documents?: number): Hooks {
    return {
      world,
      signal: stop.signal,
      onJob: () => {
        onrunning(true);
        void show({ is: "job", documents });
      },
      onState: (s) => {
        if (view.is === "job" || view.is === "queued") view.state = s;
      },
    };
  }
  const settled = () => (view.is === "job" || view.is === "queued") && onrunning(false);

  const ctx = (titles: Map<string, string>) => ({ draft: draft.schema, baseline: draft.baseline ?? draft.schema, titles, schemas: world.map((e) => e.schema) });

  export function start() {
    shown = true;
    void check();
  }

  async function check() {
    void show({ is: "checking" });
    try {
      const r = await review(draft, slug, hooks());
      settled();
      // The builder already shows what its own checks refuse.
      if ("errors" in r) return close();
      void show({ is: "review", preview: r.preview, review: reviewOf(r.preview, ctx(r.titles)) });
    } catch (e) {
      settled();
      await refused(e);
    }
  }

  async function save(preview: Preview) {
    void show({ is: "saving" });
    try {
      const entry = await confirmSave(draft, slug, preview, hooks(preview.documents));
      settled();
      onsaved(t("builder.review.saved", { name, count: topLevel(entry.schema.fields).length }));
      close();
    } catch (e) {
      settled();
      await refused(e);
    }
  }

  async function refused(e: unknown) {
    if (stop.signal.aborted) return;
    if (e instanceof Changed) return show({ is: "stale", theirs: e.theirs, changes: theirChanges(draft.baseline ?? draft.schema, e.theirs.schema) });
    const code = refusalOf(e);
    // Content changed between the review and the save: ask again over what's there now (R18).
    const preview = previewOf(e) as Preview | undefined;
    if (preview?.diff) {
      const titles = await titlesFor(draft, slug, preview, stop.signal).catch(() => new Map<string, string>());
      return show({ is: "review", preview, review: reviewOf(preview, ctx(titles)) });
    }
    const id = queuedJob(e);
    if (id) {
      void show({ is: "queued", id });
      onrunning(true);
      await follow(id, { signal: stop.signal, onState: hooks().onState }).catch(() => {});
      if (stop.signal.aborted) return;
      onrunning(false);
      if (view.is === "queued") view.done = true;
      return;
    }
    if (e instanceof ApiError && e.status === 404) return close(); // the model-changed banner says it
    if (e instanceof ApiError && e.status === 422 && code !== "duplicates" && e.errors.length) {
      onerrors(e.errors);
      return close();
    }
    show({ is: "failed", lines: e instanceof ApiError && e.status === 409 ? refusalLines(e, ctx(new Map())) : [{ mark: "invalid", text: errorText(e).text }] });
  }

  function mine(theirs: SchemaEntry) {
    // Their schema becomes the baseline, so what they added reviews as a removal (D18).
    draft.adopt($state.snapshot(theirs) as SchemaEntry);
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
        <div class="buttons"><button type="button" onclick={close}>{t("builder.review.back")}</button></div>
      {:else if view.is === "review"}
        {@const p = view.preview}
        <div class="body">{@render sections(view.review)}</div>
        <div class="buttons">
          <button type="button" onclick={close}>{t("builder.review.back")}</button>
          <button type="button" class="primary" onclick={() => save(p)}>{view.review.primary}</button>
        </div>
      {:else if view.is === "job" || view.is === "queued"}
        <p>
          {view.is === "queued"
            ? t("builder.review.queued", { name, id: view.id })
            : view.documents === undefined
              ? t("builder.review.big")
              : t("builder.review.bigCount", { count: view.documents, singular, plural })}
        </p>
        <p class="state" role="status">{!view.state ? "" : view.state === "queued" ? t("builder.review.state.queued") : t("builder.review.state.running")}</p>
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
            draft.rebase($state.snapshot(theirs) as SchemaEntry);
            close();
          }}
          onmine={() => mine(theirs)}
        />
      {:else if view.is === "failed"}
        <div role="alert">{@render lines(view.lines)}</div>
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
