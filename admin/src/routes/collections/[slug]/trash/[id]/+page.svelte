<script lang="ts">
  // A trashed document, read only (D1, D8): what it held, when it went, and Restore or Delete
  // permanently in the publish box's place.
  import { tick } from "svelte";
  import { goto } from "$app/navigation";
  import { page } from "$app/state";
  import { ApiError } from "#lib/api/errors.ts";
  import ReadOnlyDoc from "#lib/edit/ReadOnlyDoc.svelte";
  import { zonedTime } from "#lib/edit/state.ts";
  import { browserZone } from "#lib/fields/dates.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import { docHref, listHref, trashHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { errorText, session, type Problem } from "#lib/session.svelte.ts";
  import type RestoreProblem from "#lib/trash/RestoreProblem.svelte";
  import type { Refusal } from "#lib/trash/RestoreProblem.svelte";
  import TrashActions from "#lib/trash/TrashActions.svelte";
  import { purgeOne, readTrashed, restoreOne } from "#lib/trash/trash.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import Confirm from "#lib/users/Confirm.svelte";

  const slug = $derived(page.params.slug ?? "");
  const id = $derived(page.params.id ?? "");
  const entry = $derived(session.schemas.find((s) => s.schema.slug === slug && s.schema.kind !== "global" && s.schema.kind !== "block"));
  const label = $derived(entry ? labelOf(entry.schema) : { singular: "", plural: "" });

  let doc = $state.raw<{ id: string } & Record<string, unknown>>();
  // A 404: not in the Trash, never was, or out of the caller's reach (S28 tells them apart for no one).
  let missing = $state(false);
  let failed = $state<Problem>();
  let reads = $state(0);
  // "This is in the Trash." goes into its live region once that's mounted, so it's read out
  // rather than already there (D12).
  let said = $state(false);
  // Try again's focus holder, then the heading once the read lands: never the page itself.
  let area = $state<HTMLElement>();
  let again = false;
  const landed = async () => {
    await tick();
    said = !!doc;
    if (again) area?.querySelector<HTMLElement>("h1")?.focus();
    again = false;
  };
  $effect(() => {
    const [s, i] = [slug, id];
    void reads;
    doc = failed = undefined;
    missing = said = false;
    if (!entry) return;
    const ctl = new AbortController();
    readTrashed(s, i, ctl.signal).then(
      (d) => {
        doc = d;
        void landed();
      },
      (e: unknown) => {
        if (ctl.signal.aborted) return;
        if (e instanceof ApiError && e.status === 404) missing = true;
        else failed = errorText(e);
        void landed();
      },
    );
    return () => ctl.abort();
  });
  const title = $derived(entry && doc ? titleOf(entry.schema, doc) : "");
  const deletedAt = $derived(typeof doc?.deletedAt === "string" ? doc.deletedAt : null);

  let busy = $state(false);
  // A restore or delete the server refused for a reason the dialogs don't explain.
  let refused = $state<Problem>();
  // Why a restore was refused, with the dialog loaded only then (refusals.ts brings the history code).
  let why = $state<{ Dialog: typeof RestoreProblem; refusals: Refusal[]; missingLink: boolean; opener: HTMLElement }>();
  let purging = $state<{ problem?: Problem }>();

  async function restore(opener: HTMLElement) {
    if (busy || !entry) return;
    busy = true;
    refused = undefined;
    try {
      await restoreOne(slug, id);
      await goto(docHref(slug, id), { state: { restored: t("trash.restored", { title }) } });
    } catch (e) {
      // A 422's reasons are only in `errors[]`: the dialog lists them, with no "Open read only" (P24).
      if (e instanceof ApiError && e.errors.length) {
        try {
          const m = await import("#lib/trash/RestoreProblem.svelte");
          why = { Dialog: m.default, refusals: m.refusals(entry.schema.fields, e.errors, session.schemas), missingLink: e.code === "missing-link", opener };
        } catch (err) {
          refused = errorText(err);
        }
      } else refused = errorText(e);
    } finally {
      busy = false;
    }
  }

  async function purge() {
    if (busy) return;
    busy = true;
    try {
      await purgeOne(slug, id);
      purging = undefined;
      await goto(trashHref(slug));
    } catch (e) {
      if (purging) purging = { problem: errorText(e) };
    } finally {
      busy = false;
    }
  }
</script>

<svelte:head>
  <title>{entry ? title || label.singular : t("errors.notFound")} · {t("app.title")}</title>
</svelte:head>

<main class="doc">
  {#if !entry}
    <h1 class="doc-title">{t("errors.notFound")}</h1>
  {:else}
    <p class="crumb">
      <a href={listHref(slug)}>{label.plural}</a>
      <span aria-hidden="true">›</span>
      <a href={trashHref(slug)}>{t("list.tab.trash")}</a>
    </p>
    <div tabindex="-1" bind:this={area}>
    {#if missing}
      <h1 class="doc-title" tabindex="-1">{t("trash.view.missing")}</h1>
      <p><a href={trashHref(slug)}>{t("list.tab.trash")}</a></p>
    {:else if failed}
      <Banner text={failed.text} requestId={failed.requestId}
        ><button
          type="button"
          onclick={() => {
            again = true;
            area?.focus();
            reads++;
          }}>{t("errors.retry")}</button
        ></Banner
      >
    {:else if doc}
      <h1 class="doc-title" tabindex="-1">{title}</h1>
      {#if deletedAt}
        <p class="doc-meta"><time datetime={deletedAt} title={zonedTime(deletedAt, browserZone())}>{t("trash.view.deleted", { time: ago(deletedAt) })}</time></p>
      {/if}
      <div role="status">{#if said}<Banner tone="info" live={false} text={t("trash.view.inTrash")} />{/if}</div>
      {#if refused}<Banner text={refused.text} requestId={refused.requestId} />{/if}
      {#key doc}
        <ReadOnlyDoc {entry} data={doc}>
          <section class="sidebox publish" aria-labelledby="trashed-box">
            <h2 id="trashed-box">{t("list.tab.trash")}</h2>
            <TrashActions {title} {busy} onrestore={restore} onpurge={() => (purging = {})} />
          </section>
        </ReadOnlyDoc>
      {/key}
    {:else}
      <Skeleton label={t("app.loading")} rows={5} />
    {/if}
    </div>
  {/if}
  {#if why}<why.Dialog {title} refusals={why.refusals} missingLink={why.missingLink} opener={why.opener} onclose={() => (why = undefined)} />{/if}
  {#if purging}
    <Confirm title={t("trash.purge.title", { count: 1 })} action={t("trash.purge")} danger {busy} problem={purging.problem} onconfirm={purge} oncancel={() => (purging = undefined)}>
      <p>{title}</p>
    </Confirm>
  {/if}
</main>
