<script lang="ts" module>
  import type { Button, PublishState, Schedule as Times } from "./state.ts";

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
    /** Publish, Update, Publish changes or Publish now. */
    onpublish: () => void;
    onunpublish: () => void;
    /** Resolves true once scheduled, which closes the picker. */
    onschedule: (publishAt: string | null, unpublishAt: string | null) => unknown;
    oncancelschedule: () => void;
    /** Without a schedule line: a legacy `status` field can't tell scheduled apart (R28). */
    noSchedule?: boolean;
  };
</script>

<script lang="ts">
  // The publish box (D15). Without drafts: Create or Save, Move to Trash, and when it was last
  // saved. With drafts: Save draft, where the document stands, its schedule, and the publish
  // buttons D15's table gives each state. It sits in the form, so Save submits it.
  import { browserZone } from "#lib/fields/dates.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import type { Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Schedule from "./Schedule.svelte";
  import { buttons } from "./state.ts";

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
  }: {
    mode: "create" | "edit";
    /** The singular label as it reads mid-sentence; a global's as written. */
    label: string;
    global?: boolean;
    readOnly?: boolean;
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
  } = $props();

  // Ticks so "5m ago" keeps up while the screen stays open, and a picked time can pass.
  let now = $state(Date.now());
  $effect(() => {
    const timer = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(timer);
  });
  // A server clock a little ahead of this one would read "in 2s".
  const saved = $derived(updatedAt ? ago(updatedAt, Math.max(now, Date.parse(updatedAt))) : "");

  const when = $derived(new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short", timeZone }));
  const fmt = (iso: string) => when.format(Date.parse(iso));
  let editing = $state(false);
  let pickPublish = $state<string | null>(null);
  let pickUnpublish = $state<string | null>(null);
  const future = $derived(editing && !!pickPublish && Date.parse(pickPublish) > now);
  const shown = $derived(drafts ? buttons(drafts.state, { publish: drafts.mayPublish, future }) : []);
  const last = $derived(shown.at(-1));
  const primary = $derived(last === "saveDraft" || last === "unpublish" ? undefined : last);
  // D15 gives a schedule line to a draft and to a scheduled document.
  const schedulable = $derived(!!drafts?.mayPublish && !drafts.noSchedule && (drafts.state === "draft" || drafts.state === "scheduled"));
  const names = (): Partial<Record<Button, string>> => ({
    publish: t("publish.publish"),
    update: t("publish.update"),
    publishChanges: t("publish.publishChanges"),
    publishNow: t("publish.publishNow"),
    schedule: t("publish.schedule"),
  });
  const stateText = (): Record<string, string> => ({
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
  }
  async function act(b: Button) {
    if (!drafts) return;
    if (b !== "schedule") return drafts.onpublish();
    if ((await drafts.onschedule(pickPublish, pickUnpublish)) === true) close();
  }
</script>

{#if readOnly}
  <p class="box publish">{global ? t("publish.readOnlyGlobal", { label }) : t("publish.readOnly", { label })}</p>
{:else if drafts}
  <div class="box publish drafts" role="group" aria-labelledby="publish-heading">
    <h2 id="publish-heading">{t("publish.heading")}</h2>
    <button type="submit" {disabled}>{saving && drafts.busy === "saveDraft" ? t("edit.saving") : t("publish.saveDraft")}</button>
    <LiveRegion text={status} />
    <div class="lines">
      {#if drafts.state !== "new"}
        <p>{t("publish.status")} <strong>{stateText()[drafts.state]}</strong></p>
      {/if}
      {#if drafts.state === "scheduled" && drafts.schedule?.publishAt}
        <p>
          {t("publish.scheduledFor", { time: fmt(drafts.schedule.publishAt) })}
          {#if schedulable}
            <span class="pair">
              <button type="button" class="small" aria-label={t("publish.editLabel")} aria-expanded={editing} onclick={editing ? close : edit}
                >{t("publish.edit")}</button
              >
              <button type="button" class="small" aria-label={t("publish.cancelLabel")} disabled={saving} onclick={drafts.oncancelschedule}
                >{t("publish.cancel")}</button
              >
            </span>
          {/if}
        </p>
      {:else if schedulable}
        <p>
          {t("publish.when")}
          <strong>{future ? fmt(pickPublish!) : t("publish.immediately")}</strong>
          <button type="button" class="small" aria-label={t("publish.editLabel")} aria-expanded={editing} onclick={editing ? close : edit}
            >{t("publish.edit")}</button
          >
        </p>
      {/if}
      {#if drafts.schedule?.unpublishAt && !editing}
        <p>{t("publish.unpublishOn", { time: fmt(drafts.schedule.unpublishAt) })}</p>
      {/if}
      {#if schedulable && editing}
        <Schedule bind:publishAt={pickPublish} bind:unpublishAt={pickUnpublish} errors={drafts.scheduleErrors} {timeZone} onclose={close} />
      {/if}
      {#if drafts.waiting}<p class="note">{t("publish.waiting")}</p>{/if}
      {#if saved}<p class="meta">{t("publish.lastSaved", { time: saved })}</p>{/if}
    </div>
    <div class="foot">
      <span class="quiet">
        {#if shown.includes("unpublish")}
          <button type="button" class="text" disabled={saving} onclick={drafts.onunpublish}>{t("publish.unpublish")}</button>
        {/if}
        {#if mayTrash && mode === "edit"}
          <button class="trash" type="button" disabled={saving} onclick={ontrash}>{t("publish.trash")}</button>
        {/if}
      </span>
      {#if primary}
        <!-- Update waits for a change, as Save does; the others publish what's stored. -->
        <button class="primary" type="button" disabled={saving || (primary === "update" && disabled)} onclick={() => act(primary)}>
          {saving && drafts.busy === primary ? t("publish.publishing") : names()[primary]}
        </button>
      {/if}
    </div>
    <!-- Under the buttons, so a message appearing can't move them from under the pointer. -->
    {#if problem}<Banner text={problem.text} requestId={problem.requestId} />{/if}
  </div>
{:else}
  <!-- A group, not a labelled section: axe on a region landmark here crashed Firefox. -->
  <div class="box publish" role="group" aria-labelledby="publish-heading">
    <h2 id="publish-heading">{t("publish.heading")}</h2>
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
  .quiet {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 1rem;
  }
  .foot .primary {
    margin-left: auto;
  }
  /* Nothing to publish yet reads as such, not only by the cursor. */
  .foot .primary:disabled {
    opacity: 0.6;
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
