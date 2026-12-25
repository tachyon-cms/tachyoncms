<script lang="ts">
  // A document's or a global's History (D3): its versions on the left, newest first, and what
  // changed between any two on the right. Picking a version compares it with the one before.
  import "./text.ts";
  import { tick, untrack } from "svelte";
  import { MediaQuery } from "svelte/reactivity";
  import { page } from "$app/state";
  import { loadDocument, pathOf, type DocAccess, type Target } from "#lib/edit/save.ts";
  import { legacyStatus, zonedTime } from "#lib/edit/state.ts";
  import { browserZone } from "#lib/fields/dates.ts";
  import { toWritable, type LinkCache } from "#lib/form/values.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import { docHref, globalHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { can, errorText, heldRequest, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";
  import Skeleton from "#lib/ui/Skeleton.svelte";
  import { author } from "./author.ts";
  import Compare from "./Compare.svelte";
  import { rowsOf, type DiffRow } from "./diff.ts";
  import { before, diffBetween, getVersion, listVersions, type Side, type Version, type VersionPage } from "./versions.ts";

  type Obj = Record<string, unknown>;
  let { global = false }: { global?: boolean } = $props();

  const slug = $derived(page.params.slug ?? "");
  const id = $derived(global ? undefined : (page.params.id ?? ""));
  const entry = $derived(
    session.schemas.find((s) => s.schema.slug === slug && (global ? s.schema.kind === "global" : s.schema.kind !== "global" && s.schema.kind !== "block")),
  );
  const target = $derived<Target>({ slug, id, global });
  const name = $derived(entry ? labelOf(entry.schema).singular : "");
  const narrow = new MediaQuery("max-width: 959px");
  const zone = browserZone();

  let doc = $state.raw<Obj>();
  let access = $state.raw<DocAccess>();
  // The loaded document's links by title, and its data in the shape versions hold (ids for links).
  let links: LinkCache = new Map();
  let draftData: Obj = {};
  let failed = $state<Problem>();
  let reads = $state(0);
  // Each loaded page of versions, by number; page 1's total is kept while paging (P27).
  let pages = $state.raw<Record<number, VersionPage>>({});
  let at = $state(1);
  let total = $state(0);
  let compare = $state<Side | null>();
  let withSide = $state<Side>();
  let paging = false;
  // The current load's abort: a page read or pick from an older load never writes into this one.
  let live = new AbortController();
  // A page of versions that failed to load, said beside the list with its own Retry.
  let pageFailed = $state<{ problem: Problem; retry: () => void }>();

  const drafts = $derived(!!entry?.schema.versions?.drafts);
  const showDraft = $derived(drafts && access?.readDrafts === true);
  const showLive = $derived(showDraft && !!entry && !legacyStatus(entry.schema) && doc?.status === "published");
  const fixed = $derived([...(showDraft ? [["draft", t("history.currentDraft")]] : []), ...(showLive ? [["published", t("history.live")]] : [])]);
  const loaded = $derived(Object.keys(pages).map(Number).sort((a, b) => a - b).flatMap((n) => pages[n].docs));
  const current = $derived(pages[at]);
  const title = $derived(global ? name : entry && doc ? titleOf(entry.schema, { id: id ?? "", ...doc }) : "");
  const back = $derived(global ? globalHref(slug) : docHref(slug, id ?? ""));

  const kind = (v: Version) => (v.kind === "published" ? t("list.status.published") : t("list.status.draft"));
  const who = (v: Version) => author(v, session.me?.id);
  const optionText = (v: Version) => t("history.option", { kind: kind(v), time: zonedTime(v.createdAt, zone), who: who(v) });
  const sideText = (s: Side) => fixed.find(([v]) => v === s)?.[1] ?? optionText(loaded.find((v) => v.id === s)!);

  $effect(() => {
    const [s, i, e, g] = [slug, id, entry, global];
    void reads;
    return untrack(() => {
      doc = access = failed = pageFailed = compare = withSide = undefined;
      pages = {};
      at = 1;
      total = 0;
      if (!e) return;
      const ctl = new AbortController();
      live = ctl;
      const where: Target = { slug: s, id: i, global: g };
      (async () => {
        const read = await loadDocument(s, i ?? "", { draft: !!e.schema.versions?.drafts && can(s, "readDrafts"), signal: ctl.signal, global: g });
        links = new Map();
        draftData = toWritable(e.schema.fields, read.doc, links, session.schemas);
        doc = read.doc;
        // A caller reading only the published copy has no draft to compare.
        access = read.published ? { ...read.access, readDrafts: false } : read.access;
        // Refused: not one versions request (D3).
        if (access.readVersions !== true) return;
        const first = await listVersions(where, 1, ctl.signal);
        total = first.totalDocs ?? first.docs.length;
        pages = { 1: first };
        // The newest version against the one before it: the first view shows a real change.
        if (first.docs.length) await pick(first.docs[0].id);
      })().catch((err: unknown) => {
        if (!ctl.signal.aborted) failed = errorText(err);
      });
      return () => ctl.abort();
    });
  });

  /** Loads page `n` unless it's loaded; false when the load it belongs to has gone, or it failed
   * (said beside the list, with `retry`). */
  async function loadPage(n: number, signal: AbortSignal, retry: () => void): Promise<boolean> {
    pageFailed = undefined;
    if (pages[n]) return true;
    try {
      const got = await listVersions(target, n, signal);
      if (signal.aborted) return false;
      pages = { ...pages, [n]: got };
      return true;
    } catch (err) {
      if (!signal.aborted) pageFailed = { problem: errorText(err), retry };
      return false;
    }
  }

  async function turn(n: number) {
    if (paging) return;
    paging = true;
    if (await loadPage(n, live.signal, () => turn(n))) at = n;
    paging = false;
  }

  /** The loaded page that holds version `side`, if any. */
  const pageOf = (side: Side) => Number(Object.keys(pages).find((k) => pages[Number(k)].docs.some((v) => v.id === side))) || undefined;
  /** `side` as the "with" side; the list shows its page, so its row is the one checked. */
  function follow(side: Side) {
    withSide = side;
    at = pageOf(side) ?? at;
  }

  // Whether the next comparison came from the Compare or with select, so focus follows it (D12).
  // A pick in the list leaves focus there, so arrow keys keep moving through it; the live
  // region says what changed.
  let chosen = false;
  /** `side` as the "with" side, against the side D3 pairs it with. */
  async function pick(side: Side) {
    const { signal } = live;
    let other: Side | null;
    if (side === "draft") other = pages[1]?.docs[0]?.id ?? null;
    else if (side === "published") other = "draft";
    else {
      const n = pageOf(side)!;
      const i = pages[n].docs.findIndex((v) => v.id === side);
      let prev = before(pages[n], i, pages[n + 1]?.docs);
      if (prev === "load") {
        if (!(await loadPage(n + 1, signal, () => pick(side)))) return;
        prev = before(pages[n], i, pages[n + 1].docs);
      }
      // The oldest of all has nothing before it (8.3 shows it on its own).
      other = prev === "load" ? null : (prev?.id ?? null);
    }
    if (signal.aborted) return;
    chosen = false;
    follow(side);
    compare = other;
  }

  let rows = $state.raw<DiffRow[]>();
  let diffFailed = $state<Problem>();
  let diffReads = $state(0);
  let said = $state("");
  let heading = $state<HTMLElement>();
  // The newer side's data names block rows and reordered rows (D5), read once a side.
  // A cache, never drawn: nothing need react to it.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  const sides = new Map<Side, Promise<Obj>>();
  const dataOf = (where: Target, s: Side, signal: AbortSignal): Promise<Obj> => {
    if (s === "draft") return Promise.resolve(draftData);
    let p = sides.get(s);
    if (!p) {
      // Depth 0, so links are ids, as in the draft's (`toWritable`) and a version's data.
      p = s === "published" ? heldRequest<Obj>("GET", pathOf(where), { query: { depth: 0 }, signal }) : getVersion(where, s, signal).then((v) => v.data);
      sides.set(s, p);
      p.catch(() => sides.delete(s));
    }
    return p;
  };
  $effect(() => {
    const [a, b, where, e] = [compare, withSide, target, entry];
    void diffReads;
    rows = diffFailed = undefined;
    said = "";
    // The oldest of all, with nothing before it, is shown on its own (8.3).
    if (b && a === null) said = t("history.alone");
    if (!a || !b || !e) return;
    const ctl = new AbortController();
    Promise.all([diffBetween(where, a, b, ctl.signal), dataOf(where, b, ctl.signal)]).then(
      async ([d, after]) => {
        // An answer for a pair since changed (one already in hand when the abort came) is dropped.
        if (ctl.signal.aborted) return;
        rows = rowsOf(e.schema.fields, d.changes, { after, links, schemas: session.schemas, zone });
        said = rows.length ? t("history.changes", { count: rows.length }) : t("history.noDifferences");
        if (!chosen) return;
        chosen = false;
        await tick();
        heading?.focus();
      },
      (err: unknown) => {
        if (!ctl.signal.aborted) diffFailed = errorText(err);
      },
    );
    return () => ctl.abort();
  });
  // A new document starts its own reads of the sides.
  $effect(() => {
    void [slug, id, reads];
    sides.clear();
  });
</script>

{#snippet options(list: Version[])}
  {#each fixed as [value, text] (value)}<option {value}>{text}</option>{/each}
  {#each list as v (v.id)}<option value={v.id}>{optionText(v)}</option>{/each}
{/snippet}

<svelte:head>
  <title>{title ? t("history.title", { title }) : t("errors.notFound")} · {t("app.title")}</title>
</svelte:head>

<main class="doc">
  {#if !entry}
    <h1 class="doc-title">{t("errors.notFound")}</h1>
  {:else if failed}
    <Banner text={failed.text} requestId={failed.requestId}><button type="button" onclick={() => reads++}>{t("errors.retry")}</button></Banner>
  {:else if !access || !doc}
    <Skeleton label={t("app.loading")} rows={6} />
  {:else}
    <p class="crumb"><a href={back}>{global ? t("history.backGlobal", { name }) : t("history.back", { title })}</a></p>
    <h1 class="doc-title">{t("history.title", { title })}</h1>
    {#if access.readVersions !== true}
      <p>{t("history.refused")}</p>
    {:else if !current}
      <Skeleton label={t("app.loading")} rows={6} />
    {:else if !loaded.length}
      <p>{t("history.empty")}</p>
    {:else}
      <div class="history">
        <div class="versions">
          {#if narrow.current}
            <label for="history-list">{t("history.versions")}</label>
            <select id="history-list" value={withSide} onchange={(e) => pick(e.currentTarget.value)}>{@render options(current.docs)}</select>
          {:else}
            <h2 id="history-versions">{t("history.versions")}</h2>
            <div role="radiogroup" aria-labelledby="history-versions">
              {#each fixed as [value, text] (value)}
                <label><input type="radio" name="history-version" {value} checked={withSide === value} onchange={() => pick(value)} />{text}</label>
              {/each}
              {#each current.docs as v (v.id)}
                {@const full = zonedTime(v.createdAt, zone)}
                <label
                  ><input type="radio" name="history-version" value={v.id} checked={withSide === v.id} onchange={() => pick(v.id)} /><span title={full}
                    >{t("history.row", { kind: kind(v), who: who(v), when: ago(v.createdAt) })}</span
                  ><span class="vh"> {full}</span></label
                >
              {/each}
            </div>
          {/if}
          <p class="doc-meta">{t("history.count", { count: total })}</p>
          {#if pageFailed}
            <Banner text={pageFailed.problem.text} requestId={pageFailed.problem.requestId}><button type="button" onclick={pageFailed.retry}>{t("errors.retry")}</button></Banner>
          {/if}
          {#if at > 1 || current.hasNextPage}
            <p class="pages">
              {#if at > 1}<button type="button" onclick={() => turn(at - 1)}>{t("history.newer")}</button>{/if}
              {#if current.hasNextPage}<button type="button" onclick={() => turn(at + 1)}>{t("history.older")}</button>{/if}
            </p>
          {/if}
        </div>
        <section class="sidebox" aria-labelledby="history-comparing">
          <h2 id="history-comparing" tabindex="-1" bind:this={heading}>{t("history.comparing")}</h2>
          <p class="sides">
            <label for="history-compare">{t("history.compare")}</label>
            <select id="history-compare" value={compare ?? ""} onchange={(e) => ((chosen = true), (compare = e.currentTarget.value))}
              >{#if compare === null}<option value="" disabled></option>{/if}{@render options(loaded)}</select
            >
            <label for="history-with">{t("history.with")}</label>
            <select id="history-with" value={withSide} onchange={(e) => ((chosen = true), follow(e.currentTarget.value))}>{@render options(loaded)}</select>
          </p>
          {#if diffFailed}
            <Banner text={diffFailed.text} requestId={diffFailed.requestId}><button type="button" onclick={() => diffReads++}>{t("errors.retry")}</button></Banner>
          {:else if rows && compare && withSide}
            <Compare {rows} caption={t("history.caption", { a: sideText(compare), b: sideText(withSide) })} />
          {:else if compare}
            <Skeleton label={t("app.loading")} rows={3} />
          {/if}
          <LiveRegion text={said} />
        </section>
      </div>
    {/if}
  {/if}
</main>

<style>
  .history {
    display: grid;
    grid-template-columns: 17rem minmax(0, 1fr);
    gap: 1.5rem;
    align-items: start;
  }
  h1 {
    margin-bottom: 1.5rem;
  }
  h2 {
    margin: 0 0 0.5rem;
    font-size: 1rem;
  }
  [role="radiogroup"] {
    display: grid;
    gap: 0.125rem;
  }
  /* The row being compared reads as picked, not only by its dot. */
  [role="radiogroup"] label {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    margin: 0;
    padding: 0.375rem 0.5rem;
    border-radius: 4px;
    font-weight: 400;
  }
  [role="radiogroup"] label:has(:checked) {
    background: var(--c-accent-soft);
  }
  .sides {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 0.5rem 0.75rem;
    align-items: center;
  }
  .sides label {
    margin: 0;
  }
  .pages {
    display: flex;
    gap: 0.5rem;
  }
  @media (width < 960px) {
    .history {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  @media (width < 600px) {
    .sides {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
