<script lang="ts" module>
  import type { Button, PublishState, Schedule as Times } from "./state.ts";

  export type AutoState = { kind: "saving" } | { kind: "saved"; at: string } | { kind: "failed"; detail: string } | { kind: "held" } | null;

  /** What the box needs for a collection with drafts (D15). */
  export type Drafts = {
    state: PublishState;
    mayPublish: boolean;
    /** What's scheduled; null with a legacy `status` field, whose box has no schedule (R28). */
    schedule: Times | null;
    /** A draft save since the schedule was set, which the scheduled publish won't ship. */
    waiting?: boolean;
    /** The action running, so its button can say so. */
    busy?: Button | null;
    /** What the server said of the times, by side. */
    scheduleErrors?: { publishAt?: string[]; unpublishAt?: string[] };
    /** A scheduled document that is published already: whether its draft differs. */
    live?: "published" | "changed";
    /** The schedule couldn't be read, so the box can't say what's pending. */
    unknown?: boolean;
    /** The diff couldn't be read after a save. */
    diffUnknown?: boolean;
    /** Publish, Update, Publish changes or Publish now, with an unpublish time picked alone.
     * Each callback resolves true when it went through. */
    onpublish: (unpublishAt: string | null) => unknown;
    onunpublish: () => unknown;
    onschedule: (publishAt: string | null, unpublishAt: string | null) => unknown;
    oncancelschedule: () => unknown;
    /** Where autosave stands, when the collection autosaves; replaces "Last saved". */
    auto?: AutoState;
    /** Try again, after a failed autosave. */
    onretry?: () => void;
    /** Without a schedule line: a legacy `status` field can't tell scheduled apart (R28). */
    noSchedule?: boolean;
  };
</script>

<script lang="ts">
  // The publish box (D15). Without drafts: Create or Save, Move to Trash, and when it was last
  // saved. With drafts: Save draft, where the document stands, its schedule, and the publish
  // buttons D15's table gives each state. It sits in the form, so Save submits it.
  import { tick } from "svelte";
  import type { ResolvedPathname } from "$app/types";
  import { browserZone } from "#lib/fields/dates.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Schedule from "./Schedule.svelte";
  import { buttons, zonedTime } from "./state.ts";

  let {
    mode,
    label,
    global = false,
    readOnly = false,
    saving,
    disabled,
    status,
    updatedAt,
    problem,
    mayTrash,
    ontrash,
    drafts,
    timeZone = browserZone(),
    revisions,
  }: {
    mode: "create" | "edit";
    /** The singular label as it reads mid-sentence; a global's as written. */
    label: string;
    global?: boolean;
    /** True, or the line to show in place of the access wording (D9: who holds the lock). */
    readOnly?: boolean | string;
    saving: boolean;
    /** Whether saving is blocked: nothing changed, or a save is on its way. */
    disabled: boolean;
    /** What the last save said, announced. */
    status: string;
    updatedAt?: string | null;
    problem?: Problem;
    mayTrash: boolean;
    ontrash: () => void;
    drafts?: Drafts;
    timeZone?: string;
    /** The Revisions line (D2); `count` is null while it loads. Left out, there's no line. */
    revisions?: { count: number | null; href: ResolvedPathname };
  } = $props();

  // Ticks so "5m ago" keeps up while the screen stays open, and a picked time can pass.
  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });
  // A server clock a little ahead of this one would read "in 2s".
  const saved = $derived(updatedAt ? ago(updatedAt, Math.max(now, Date.parse(updatedAt))) : "");

  const fmtZoned = (iso: string) => zonedTime(iso, timeZone);
  const clock = $derived(new Intl.DateTimeFormat("en", { timeStyle: "short", timeZone }));
  let invalid = $state(false);
  let editBtn = $state<HTMLButtonElement>();
  let statusEl = $state<HTMLElement>();
  let headingEl = $state<HTMLElement>();
  // Save is disabled while it saves and, once stored, until the next change, and a disabled
  // button drops focus to the page: then the status line takes it, or the box's heading.
  let wasSaving = false;
  $effect(() => {
    if (wasSaving && !saving && (!document.activeElement || document.activeElement === document.body)) (statusEl ?? headingEl)?.focus();
    wasSaving = saving;
  });
  let editing = $state(false);
  let pickPublish = $state<string | null>(null);
  let pickUnpublish = $state<string | null>(null);
  const future = $derived(editing && !!pickPublish && Date.parse(pickPublish) > now);
  const shown = $derived(drafts ? buttons(drafts.state, { publish: drafts.mayPublish, future, live: !!drafts.live }) : []);
  const last = $derived(shown.at(-1));
  const primary = $derived(last === "saveDraft" || last === "unpublish" ? undefined : last);
  // D15 gives a schedule line to a draft and to a scheduled document. A new one shows the line
  // its first save will, without Edit, as it can't be scheduled before it's stored: that save
  // mustn't move Publish from under a pointer pressing it.
  const schedulable = $derived(!!drafts?.mayPublish && !drafts.noSchedule && (drafts.state === "new" || drafts.state === "draft" || drafts.state === "scheduled"));
  const names = (): Partial<Record<Button, string>> => ({
    publish: t("publish.publish"),
    update: t("publish.update"),
    publishChanges: t("publish.publishChanges"),
    publishNow: t("publish.publishNow"),
    schedule: t("publish.schedule"),
  });
  const stateText = (): Record<string, string> => ({
    // As WordPress says of a new post: what its first save makes it.
    new: t("publish.state.draft"),
    draft: t("publish.state.draft"),
    published: t("publish.state.published"),
    changed: t("publish.state.changed"),
    scheduled: t("publish.state.scheduled"),
  });

  function edit() {
    pickPublish = drafts?.schedule?.publishAt ?? null;
    pickUnpublish = drafts?.schedule?.unpublishAt ?? null;
    editing = true;
  }
  function close() {
    editing = false;
    pickPublish = pickUnpublish = null;
    invalid = false;
  }
  /** Closes the picker and puts focus back where it was opened from, which stays drawn. */
  async function closed() {
    close();
    await tick();
    editBtn?.focus();
  }
  async function act(b: Button) {
    if (!drafts) return;
    if (b !== "schedule") {
      if ((await drafts.onpublish(editing ? pickUnpublish : null)) !== true) return;
      close();
      // Publish becomes Update, disabled until the next change, and a disabled button drops
      // focus to the page; the status line says what happened. A new document opens its own
      // screen, which takes focus itself.
      if (mode === "edit") {
        await tick();
        statusEl?.focus();
      }
      return;
    }
    if ((await drafts.onschedule(pickPublish, pickUnpublish)) === true) await closed();
  }
  /** Unpublish and Cancel take away the button pressed; the status line says what changed. */
  async function settled(action: () => unknown) {
    if ((await action()) !== true) return;
    await tick();
    statusEl?.focus();
  }
</script>

{#snippet revisionsLine()}
  {#if revisions}
    <p class="meta">{revisions.count === null ? t("publish.revisionsLoading") : t("publish.revisions", { count: revisions.count })} <a href={revisions.href} aria-label={t("publish.browseLabel")}>{t("publish.browse")}</a></p>
  {/if}
{/snippet}

{#if readOnly}
  <div class="box publish">
    <p class="flat">{typeof readOnly === "string" ? readOnly : global ? t("publish.readOnlyGlobal", { label }) : t("publish.readOnly", { label })}</p>
    {@render revisionsLine()}
  </div>
{:else if drafts}
  <div class="box publish drafts" role="group" aria-labelledby="publish-heading">
    <h2 id="publish-heading" tabindex="-1" bind:this={headingEl}>{t("publish.heading")}</h2>
    <button type="submit" {disabled}>{saving && drafts.busy === "saveDraft" ? t("edit.saving") : t("publish.saveDraft")}</button>
    <LiveRegion text={status} />
    <div class="lines">
      <p tabindex="-1" bind:this={statusEl}>
        {t("publish.status")} <strong>{stateText()[drafts.state === "scheduled" && drafts.live ? drafts.live : drafts.state]}</strong>
      </p>
      {#if drafts.state === "scheduled" && drafts.schedule?.publishAt}
        <p>
          {t("publish.scheduledFor", { time: fmtZoned(drafts.schedule.publishAt) })}
          {#if schedulable}
            <span class="pair">
              <button
                type="button"
                class="small"
                aria-label={t("publish.editLabel")}
                aria-expanded={editing}
                bind:this={editBtn}
                onclick={editing ? closed : edit}>{t("publish.edit")}</button
              >
              <button
                type="button"
                class="small"
                aria-label={t("publish.cancelLabel")}
                disabled={saving}
                onclick={() => settled(drafts.oncancelschedule)}>{t("publish.cancel")}</button
              >
            </span>
          {/if}
        </p>
      {:else if schedulable}
        <p>
          {t("publish.when")}
          <strong>{future ? fmtZoned(pickPublish!) : t("publish.immediately")}</strong>
          {#if drafts.state !== "new"}
            <button
              type="button"
              class="small"
              aria-label={t("publish.editLabel")}
              aria-expanded={editing}
              bind:this={editBtn}
              onclick={editing ? closed : edit}>{t("publish.edit")}</button
            >
          {/if}
        </p>
      {/if}
      {#if drafts.schedule?.unpublishAt && !editing}
        <p>{t("publish.unpublishOn", { time: fmtZoned(drafts.schedule.unpublishAt) })}</p>
      {/if}
      {#if schedulable && editing}
        <Schedule
          bind:publishAt={pickPublish}
          bind:unpublishAt={pickUnpublish}
          bind:invalid
          errors={drafts.scheduleErrors}
          {timeZone}
          {now}
          onclose={closed}
        />
      {/if}
      {#if drafts.unknown}<p class="note">{t("publish.unknown")}</p>{/if}
      {#if drafts.diffUnknown}<p class="note">{t("publish.diffUnknown")}</p>{/if}
      {#if drafts.waiting}<p class="note">{t("publish.waiting")}</p>{/if}
    </div>
    <div class="foot">
      <span class="quiet">
        {#if shown.includes("unpublish")}
          <button type="button" class="text" disabled={saving} onclick={() => settled(drafts.onunpublish)}>{t("publish.unpublish")}</button>
        {/if}
        {#if mayTrash && mode === "edit"}
          <button class="trash" type="button" disabled={saving} onclick={ontrash}>{t("publish.trash")}</button>
        {/if}
      </span>
      {#if primary}
        <!-- Update waits for a change, as Save does; the others publish what's stored. -->
        <button class="primary" type="button" disabled={saving || (primary === "update" && disabled) || (editing && invalid)} onclick={() => act(primary)}>
          {saving && drafts.busy === primary ? t("publish.publishing") : names()[primary]}
        </button>
      {/if}
    </div>
    <!-- Under the buttons, so a message appearing can't move them from under the pointer:
         an autosave starting is one. -->
    <div class="lines">
      {#if drafts.auto?.kind === "saving"}
        <p class="meta">{t("autosave.saving")}</p>
      {:else if drafts.auto?.kind === "saved"}
        <p class="meta">{t("autosave.saved", { time: clock.format(Date.parse(drafts.auto.at)) })}</p>
      {:else if drafts.auto?.kind === "held"}
        <p class="note">{t("autosave.held")}</p>
      {:else if drafts.auto?.kind === "failed"}
        <!-- Said once, when it happens; quiet, since the form is still all here. -->
        <p class="note" role="status">
          {t("autosave.failed", { detail: drafts.auto.detail })}
          <button type="button" class="small" disabled={saving} onclick={drafts.onretry}>{t("autosave.retry")}</button>
        </p>
      {:else if saved}<p class="meta">{t("publish.lastSaved", { time: saved })}</p>{/if}
      <!-- Last, as the autosave note is: the count arrives after the first save, and a line
           above the buttons would move Publish from under a pointer pressing it. -->
      {@render revisionsLine()}
    </div>
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
  </div>
{:else}
  <!-- A group, not a labelled section: axe on a region landmark here crashed Firefox. -->
  <div class="box publish" role="group" aria-labelledby="publish-heading">
    <h2 id="publish-heading" tabindex="-1" bind:this={headingEl}>{t("publish.heading")}</h2>
    <button class="primary" type="submit" {disabled}>
      {saving ? t("edit.saving") : mode === "create" ? t("publish.create") : t("edit.save")}
    </button>
    <LiveRegion text={status} />
    {#if saved}<p class="meta">{t("publish.lastSaved", { time: saved })}</p>{/if}
    <!-- Under the button, so a message appearing can't move it from under the pointer. -->
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
    {#if mayTrash && mode === "edit"}
      <button class="trash solo" type="button" disabled={saving} onclick={ontrash}>{t("publish.trash")}</button>
    {/if}
    {@render revisionsLine()}
  </div>
{/if}

<style>
  .box {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1rem;
  }
  .flat {
    margin: 0;
  }
  .meta {
    margin: 0.5rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .publish :global(.banner) {
    margin: 0.75rem 0 0;
  }
  .lines p {
    margin: 0.5rem 0 0;
  }
  .note {
    color: var(--c-warn);
    font-size: 0.875rem;
  }
  .pair {
    white-space: nowrap;
  }
  .small {
    min-height: 1.5rem;
    margin-left: 0.25rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
  /* The last row: the quiet and the destructive actions left, the one that ships right, as
     WordPress lays it out. */
  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.75rem;
    margin: 0.75rem -1rem 0;
    padding: 0.75rem 1rem 0;
    border-top: 1px solid var(--c-line);
  }
  /* Stacked, so the primary keeps the row beside them in the 20rem column. */
  .quiet {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 0.25rem;
  }
  .foot .primary {
    margin-left: auto;
  }
  .text,
  .trash {
    padding: 0;
    min-height: 1.5rem;
    border: 0;
    background: none;
    text-decoration: underline;
  }
  .text {
    color: var(--c-text);
  }
  /* A destructive action reads as a red link, as WordPress's does (D21). */
  .trash {
    color: var(--c-danger);
  }
  .solo {
    display: block;
    margin-top: 0.75rem;
  }
</style>
