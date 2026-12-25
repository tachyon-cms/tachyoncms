<script lang="ts">
  import { onDestroy, tick, untrack, type Snippet } from "svelte";
  import { request } from "#lib/api/client.ts";
  import { t } from "#lib/i18n/t.ts";
  import { errorText } from "#lib/session.svelte.ts";
  import Combobox, { type Option } from "#lib/ui/Combobox.svelte";
  import Dialog from "#lib/ui/Dialog.svelte";
  import Confirm from "#lib/users/Confirm.svelte";
  import { MAX_MATCHING, move, running as runningText, publish, purge, restore, summary, trash, unpublish, type Item, type Kind, type Outcome } from "./bulk.ts";
  import { FOLDERS } from "./folders.ts";

  // The bar above a list (D16): how many are picked, the actions the caller may take on them,
  // their progress, and the summary after, with Undo for a trash. It sits in the page's flow,
  // never over it, so it can't hide what has focus.
  let {
    slug,
    label,
    actions,
    count,
    onPage,
    pageFull,
    total,
    matching,
    onselectall,
    onclear,
    items,
    ondone,
    lead,
    listKey = "",
    remove,
    onwhy,
  }: {
    slug: string;
    /** The collection's name as it reads in a sentence. */
    label: { one: string; other: string };
    /** `restore` and `purge` are the Trash's, offered there alone. */
    actions: { trash: boolean; publish: boolean; unpublish: boolean; move: boolean; restore: boolean; purge: boolean };
    /** How many are picked (every match, once all are). */
    count: number;
    /** How many documents the page shows. */
    onPage: number;
    /** Every document on the page is picked. */
    pageFull: boolean;
    /** How many the list matches in all. */
    total: number;
    /** All `total` are picked, not just the page's. */
    matching: boolean;
    onselectall: () => void;
    onclear: () => void;
    /** The picked documents, read when an action starts; `signal` fires if the list changes
     * meanwhile. */
    items: (signal: AbortSignal) => Promise<Item[] | "too-many">;
    /** An action or an Undo finished: the list reads itself again, picking nothing. */
    ondone: () => void;
    /** Shown first, such as the library's page checkbox. */
    lead?: Snippet;
    /** The list's search, filters, tab and folder: a change while the matches are read
     * stops the action, since they'd be another list's. */
    listKey?: string;
    /** Set where there's no Trash (users): the trash button deletes for good instead, through
     * this, which asks first and answers what it deleted, or nothing on Cancel. No Undo.
     * `opener` is the button, for focus to go back to. */
    remove?: (items: Item[], opener?: HTMLElement) => Promise<Outcome | undefined>;
    /** A restore refused with field errors gets "See why", which calls this with the refusal. */
    onwhy?: (failure: Outcome["failed"][number], opener: HTMLElement) => void;
  } = $props();

  const uid = $props.id();
  let running = $state<{ kind: Kind; done: number; of: number }>();
  let gathering = $state(false);
  let tooMany = $state(false);
  // The last action's summary, for a trash the ones Undo brings back, and for a restore the
  // refusals "See why" explains, and for a publish someone's editing stopped, the ones it held.
  let said = $state<{ text: string; undo?: Item[]; why?: Outcome["failed"]; held?: Item[]; earlier?: Pick<Outcome, "done" | "failed"> }>();
  // Delete permanently's confirm, open with the documents it asks about.
  let purging = $state<{ items: Item[]; opener?: HTMLElement }>();
  let purgeButton = $state<HTMLButtonElement>();
  let undoButton = $state<HTMLButtonElement>();
  let trashButton = $state<HTMLButtonElement>();
  let saidBox = $state<HTMLElement>();
  let error = $state("");
  let moving = $state(false);
  let target = $state<Option>();
  let targetError = $state("");
  const busy = $derived(!!running || gathering);
  // The action or Undo under way. Gone with the bar, it starts no more writes.
  let ctl: AbortController | undefined;
  let gatherCtl: AbortController | undefined;
  onDestroy(() => {
    ctl?.abort();
    gatherCtl?.abort();
  });
  $effect(() => {
    void listKey;
    untrack(() => gatherCtl?.abort());
  });
  const allLabel = $derived(t("list.folders.all", { label: label.other }));

  // A new selection starts again.
  $effect(() => {
    if (count || matching) tooMany = false;
  });

  function selectAll() {
    if (total > MAX_MATCHING) tooMany = true;
    else onselectall();
  }

  /** `earlier`: what the publish whose held ones "Publish the others" sends did, counted in its
   * summary too (P39). */
  async function act(kind: Kind, folder?: Option, confirmed?: Item[], earlier: Pick<Outcome, "done" | "failed"> = { done: [], failed: [] }) {
    if (busy) return;
    [error, said, tooMany] = ["", undefined, false];
    let picked: Item[] | "too-many";
    if (confirmed) picked = confirmed;
    else {
      gathering = true;
      const gather = (gatherCtl = new AbortController());
      try {
        picked = await items(gather.signal);
      } catch (e) {
        if (!gather.signal.aborted) error = errorText(e).text;
        return;
      } finally {
        gathering = false;
        gatherCtl = undefined;
      }
      if (gather.signal.aborted) return;
    }
    if (picked === "too-many") {
      tooMany = true;
      return;
    }
    // Asked first, with the count gathered: it can't be undone (D8).
    if (kind === "purge" && !confirmed) {
      purging = { items: picked, opener: purgeButton };
      return;
    }
    let out: Outcome | undefined;
    if (kind === "delete") out = await remove?.(picked, trashButton);
    else {
      running = { kind, done: 0, of: picked.length };
      const step = (n: number) => running && (running.done = n);
      const { signal } = (ctl = new AbortController());
      if (kind === "trash") out = await trash(slug, picked, step, signal);
      else if (kind === "restore") out = await restore(slug, picked, step, signal);
      else if (kind === "purge") out = await purge(slug, picked, step, signal);
      else if (kind === "publish") out = await publish(slug, picked, step, signal);
      else if (kind === "unpublish") out = await unpublish(slug, picked, step, signal);
      else out = await move(slug, picked, folder?.value || null, step, signal);
      if (signal.aborted) return;
      running = undefined;
    }
    if (!out) return;
    out = { ...out, done: [...earlier.done, ...out.done], failed: [...earlier.failed, ...out.failed] };
    said = {
      text: summary(kind, out, label, folder?.label),
      undo: kind === "trash" && out.done.length ? out.done : undefined,
      why: kind === "restore" && onwhy ? out.failed.filter((f) => f.errors) : undefined,
      held: out.held,
      earlier: out.held && { done: out.done, failed: out.failed },
    };
    ondone();
    await land();
  }

  async function undo() {
    if (busy || !said?.undo) return;
    const back = said.undo;
    running = { kind: "restore", done: 0, of: back.length };
    const { signal } = (ctl = new AbortController());
    const out = await restore(slug, back, (n) => running && (running.done = n), signal);
    if (signal.aborted) return;
    running = undefined;
    said = { text: summary("restore", out, label) };
    ondone();
    await land();
  }

  // The button pressed is disabled or gone by now, so focus goes where the result is.
  async function land() {
    await tick();
    (undoButton ?? saidBox)?.focus();
  }

  function purgeConfirmed() {
    const picked = purging!.items;
    purging = undefined;
    void act("purge", undefined, picked);
  }

  async function folders(q: string): Promise<Option[]> {
    const where = {
      and: [
        ...(q ? [{ name: { like: q } }] : []),
        { or: [{ collections: { contains: slug } }, { collections: { exists: false } }] },
      ],
    };
    const a = await request<{ docs: { id: string; name: string }[] }>("GET", `/api/${FOLDERS}`, {
      query: { where, sort: "name", limit: 10, select: { name: true } },
    });
    const top = !q || allLabel.toLowerCase().includes(q.toLowerCase()) ? [{ value: "", label: allLabel }] : [];
    return [...top, ...a.docs.map((f) => ({ value: f.id, label: f.name }))];
  }

  function chooseFolder() {
    [target, targetError, moving] = [undefined, "", true];
  }

  function moveTo(e: SubmitEvent) {
    e.preventDefault();
    if (!target) {
      targetError = t("bulk.pickFolder");
      return;
    }
    const to = target;
    moving = false;
    void act("move", to);
  }
</script>

<div class="bulk" class:picked={count > 0} role="region" aria-label={t("bulk.region")}>
  <div class="row">
    {@render lead?.()}
    <p class="count">{count ? t("bulk.selected", { count }) : t("bulk.none")}</p>
    <div class="actions">
      {#if actions.trash}
        <button type="button" class="danger" bind:this={trashButton} disabled={!count || busy} onclick={() => act(remove ? "delete" : "trash")}>{remove ? t("users.bulk.delete") : t("bulk.trash")}</button>
      {/if}
      {#if actions.publish}
        <button type="button" disabled={!count || busy} onclick={() => act("publish")}>{t("bulk.publish")}</button>
      {/if}
      {#if actions.unpublish}
        <button type="button" disabled={!count || busy} onclick={() => act("unpublish")}>{t("bulk.unpublish")}</button>
      {/if}
      {#if actions.move}
        <button type="button" disabled={!count || busy} onclick={chooseFolder}>{t("bulk.move")}</button>
      {/if}
      {#if actions.restore}
        <button type="button" disabled={!count || busy} onclick={() => act("restore")}>{t("trash.restore")}</button>
      {/if}
      {#if actions.purge}
        <button type="button" class="danger" bind:this={purgeButton} disabled={!count || busy} onclick={() => act("purge")}>{t("trash.purge")}</button>
      {/if}
    </div>
  </div>

  {#if matching}
    <p class="more">
      {t("bulk.allSelected", { count: total })}
      <button type="button" class="link" disabled={busy} onclick={onclear}>{t("bulk.clearSelection")}</button>
    </p>
  {:else if pageFull && total > onPage}
    <p class="more">
      {t("bulk.pageSelected", { count: onPage })}
      <button type="button" class="link" onclick={selectAll}>{t("bulk.selectAll", { count: total })}</button>
    </p>
  {/if}
  {#if tooMany}<p class="refused" role="alert">{t("bulk.tooMany")}</p>{/if}
  {#if error}<p class="refused" role="alert">{error}</p>{/if}

  {#if gathering}
    <p class="working">{t("bulk.gathering", { count: total })}</p>
  {:else if running}
    <div class="working">
      <progress id="{uid}-progress" max={running.of} value={running.done} aria-label={t("bulk.progress")}></progress>
      <span>{runningText(running.kind, running.done, running.of)}</span>
    </div>
  {/if}

  <div class="said" class:shown={!!said}>
    <!-- Always there, so a screen reader hears the summary as it changes; Undo sits beside it. -->
    <p role="status" tabindex="-1" bind:this={saidBox}>{said?.text ?? ""}</p>
    {#if said?.undo}
      <button type="button" bind:this={undoButton} disabled={busy} onclick={undo}>{t("bulk.undo")}</button>
    {/if}
    {#if said?.held}
      <!-- locks.json is loaded: only a 423 holds any. -->
      <button type="button" disabled={busy} onclick={() => act("publish", undefined, said?.held, said?.earlier)}>{t("locks.publishOthers")}</button>
    {/if}
    {#if said?.why?.length}
      <ul class="why">
        {#each said.why as f (f.item.id)}
          <li>
            <span>{f.item.title}</span>
            <button type="button" class="link" onclick={(e) => onwhy?.(f, e.currentTarget)}>{t("trash.seeWhy")} <span class="vh">{f.item.title}</span></button>
          </li>
        {/each}
      </ul>
    {/if}
  </div>
</div>

{#if purging}
  <Confirm
    title={t("trash.purge.title", { count: purging.items.length })}
    action={t("trash.purge")}
    danger
    busy={false}
    opener={purging.opener}
    onconfirm={purgeConfirmed}
    oncancel={() => (purging = undefined)}
  />
{/if}

{#if moving}
  <Dialog title={t("bulk.moveTitle", { count, label: count === 1 ? label.one : label.other })}>
    <form novalidate onsubmit={moveTo}>
      <label for="{uid}-folder">{t("bulk.folder")}</label>
      <Combobox
        id="{uid}-folder"
        search={folders}
        delay={200}
        onpick={(o) => ([target, targetError] = [o, ""])}
        aria-invalid={targetError ? "true" : undefined}
        aria-describedby={targetError ? `${uid}-folder-err` : undefined}
      />
      {#if targetError}<p id="{uid}-folder-err" class="field-error">{targetError}</p>{/if}
      <div class="dialog-actions">
        <button type="submit" class="primary">{t("bulk.moveButton")}</button>
        <button type="button" onclick={() => (moving = false)}>{t("bulk.cancel")}</button>
      </div>
    </form>
  </Dialog>
{/if}

<style>
  .bulk {
    margin: 0 0 1rem;
    padding: 0.5rem 0.75rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  /* A selection tints the bar, so it reads as a mode the list is in. */
  .bulk.picked {
    border-color: var(--c-accent);
    background: var(--c-accent-soft);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: center;
  }
  .count {
    margin: 0;
    font-weight: 600;
    min-width: 7rem;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  .actions button {
    min-height: 2rem;
    padding: 0.25rem 0.75rem;
  }
  .danger:not(:disabled) {
    border-color: var(--c-danger);
    color: var(--c-danger);
  }
  .more,
  .refused,
  .working {
    margin: 0.5rem 0 0;
  }
  .more {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.5rem;
    align-items: center;
  }
  .refused {
    color: var(--c-danger);
    font-weight: 600;
  }
  .working {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.75rem;
    align-items: center;
    color: var(--c-muted);
  }
  progress {
    width: min(16rem, 100%);
    accent-color: var(--c-accent);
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
  .said.shown {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: center;
    margin-top: 0.5rem;
    padding: 0.5rem 0.75rem;
    border-left: 4px solid var(--c-accent);
    background: var(--c-surface);
  }
  .said p {
    flex: 1 1 20rem;
    margin: 0;
    overflow-wrap: anywhere;
  }
  .said button {
    min-height: 2rem;
    padding: 0.25rem 0.75rem;
  }
  /* Under the summary, each refused restore with the way to its reasons. */
  .why {
    flex-basis: 100%;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .why .link {
    min-height: 1.5rem;
    padding: 0;
  }
  .why li {
    display: flex;
    flex-wrap: wrap;
    gap: 0 0.75rem;
    align-items: center;
    overflow-wrap: anywhere;
  }
  .dialog-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
