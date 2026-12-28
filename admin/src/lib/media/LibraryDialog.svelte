<script lang="ts">
  import { getContext, tick } from "svelte";
  import { request } from "#lib/api/client.ts";
  import type { Query, Where } from "#lib/api/where.ts";
  import { t } from "#lib/i18n/t.ts";
  import { FOLDERS, folderWhere, subfolderWhere, trailTo, type Crumb } from "#lib/list/folders.ts";
  import { foldersOn, searchFields } from "#lib/list/query.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { can, errorText, fieldAccess, type Field, type Schema } from "#lib/session.svelte.ts";
  import { FORM, type FormContext } from "#lib/fields/props.ts";
  import type { LinkedFrom } from "#lib/fields/relationship.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import Uploads from "./Uploads.svelte";

  type Doc = { id: string } & Record<string, unknown>;
  const PAGE = 24;

  // The library in a dialog, for an upload field (D14, D18): its folders as buttons that open
  // in place, its files as buttons that choose them, a search, and Upload new. A native modal:
  // focus goes in, Escape closes it, and focus goes back where it was.
  let {
    schema,
    field,
    from,
    chosen,
    many,
    opener,
    onpick,
    onclose,
  }: {
    schema: Schema;
    field: Field;
    /** The field the picked file goes in, so the server narrows the library to what it takes. */
    from?: LinkedFrom;
    /** IDs already chosen in this collection, which can't be chosen twice. */
    chosen: string[];
    /** Stays open after a pick, for another. */
    many: boolean;
    /** What gets focus back on close. A click doesn't focus a button in Safari, so the caller
     * passes the one clicked; else whatever had focus when the dialog opened. */
    opener?: HTMLElement;
    onpick: (doc: Doc) => void;
    onclose: () => void;
  } = $props();

  const id = $props.id();
  // In a form nothing is saved from (the builder's editor view), nothing is uploaded either.
  const sample = getContext<FormContext | undefined>(FORM)?.sample;
  const slug = $derived(schema.slug);
  const label = $derived(labelOf(schema).plural);
  const inline = $derived(/^.[a-z]/.test(label) ? label.charAt(0).toLowerCase() + label.slice(1) : label);
  // `folder` only to someone who can read folders too, as the library page does.
  const readable = (name: string) => fieldAccess(slug, name).read && (name !== "folder" || can(FOLDERS, "read"));
  const browsing = $derived(foldersOn(schema, readable));
  const searchable = $derived(searchFields(schema).filter(readable));
  const isObj = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
  const str = (v: unknown) => (typeof v === "string" ? v : "");
  // "A cat, cat.png": what the picture shows, then which file, then whether it's chosen.
  const nameOf = (d: Doc, taken: boolean) =>
    `${str(d.alt) ? `${str(d.alt)}, ` : ""}${str(d.filename) || d.id}${taken ? `, ${t("media.chosenSuffix")}` : ""}`;

  let el: HTMLDialogElement;
  let q = $state("");
  let folder = $state<string | null>(null);
  let crumbs = $state<Crumb[]>([]);
  let subs = $state<Crumb[]>([]);
  let docs = $state<Doc[]>([]);
  let total = $state(0);
  let page = $state(1);
  let loading = $state(false);
  let problem = $state("");
  let said = $state("");
  let uploading = $state(false);
  // Bumped to read the files again (after an upload).
  let changed = $state(0);
  // Each read of the first page starts a new generation; a later page from an older one is dropped.
  let gen = 0;

  $effect(() => {
    const back = opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    el.showModal();
    return () => {
      el.close();
      // After the dialog is gone, so the page is no longer inert.
      setTimeout(() => {
        if (back?.isConnected) back.focus();
      });
    };
  });

  function query(p: number): Query {
    const text = q.trim();
    const parts: Where[] = [];
    if (text && searchable.length) {
      const likes = searchable.map((f) => ({ [f]: { like: text } }));
      parts.push(likes.length > 1 ? { or: likes } : likes[0]);
    } else if (browsing) parts.push(folderWhere(folder));
    if (!from && isObj(field.filterOptions)) parts.push(field.filterOptions as Where);
    return {
      ...(parts.length && { where: parts.length > 1 ? { and: parts } : parts[0] }),
      sort: "-createdAt",
      limit: PAGE,
      page: p,
      depth: 0,
      ...(from && { linkedFrom: from.field }),
      ...(!!schema.versions?.drafts && can(slug, "readDrafts") && (from?.drafts ?? true) && { draft: true }),
    };
  }

  // The files, read again whenever the folder, the search or an upload changes them.
  $effect(() => {
    void changed;
    const qy = query(1);
    const ctl = new AbortController();
    gen++;
    loading = true;
    problem = "";
    request<{ docs: Doc[]; totalDocs: number }>("GET", `/api/${encodeURIComponent(slug)}`, { query: qy, signal: ctl.signal })
      .then((a) => {
        [docs, total, page, loading] = [a.docs, a.totalDocs, 1, false];
      })
      .catch((e: unknown) => {
        if (e instanceof DOMException && e.name === "AbortError") return;
        [problem, loading] = [errorText(e).text, false];
      });
    return () => ctl.abort();
  });

  // The folders in the one open, and the trail to it; none while searching, which looks everywhere.
  $effect(() => {
    if (!browsing || q.trim()) {
      subs = [];
      return;
    }
    const at = folder;
    const ctl = new AbortController();
    request<{ docs: Crumb[] }>("GET", `/api/${FOLDERS}`, {
      query: { where: subfolderWhere(slug, at), sort: "name", limit: 100, select: { name: true } },
      signal: ctl.signal,
    })
      .then((a) => (subs = a.docs.map((f) => ({ id: f.id, name: f.name }))))
      .catch(() => (subs = []));
    if (at) trailTo(at, ctl.signal).then((c) => (crumbs = c.crumbs), () => (crumbs = []));
    else crumbs = [];
    return () => ctl.abort();
  });

  async function more() {
    if (loading) return;
    loading = true;
    // Another folder, search or upload read the files again meanwhile: this page, and the
    // loading state, belong to that read now.
    const mine = gen;
    try {
      const a = await request<{ docs: Doc[]; totalDocs: number }>("GET", `/api/${encodeURIComponent(slug)}`, { query: query(page + 1) });
      if (mine !== gen) return;
      const seen = new Set(docs.map((d) => d.id));
      [docs, total, page] = [[...docs, ...a.docs.filter((d) => !seen.has(d.id))], a.totalDocs, page + 1];
    } catch (e) {
      if (mine === gen) problem = errorText(e).text;
    } finally {
      if (mine === gen) loading = false;
    }
  }

  async function open(to: string | null) {
    folder = to;
    await tick();
    // The folder's own name in the trail, so focus isn't lost with the button that opened it.
    el.querySelector<HTMLElement>("[data-here]")?.focus();
  }

  function search(e: SubmitEvent) {
    e.preventDefault();
    q = String(new FormData(e.currentTarget as HTMLFormElement).get("q") ?? "");
  }

  async function choose(d: Doc) {
    if (chosen.includes(d.id)) return;
    onpick(d);
    if (!many) return onclose();
    said = "";
    await tick();
    said = t("media.picked", { name: str(d.filename) || d.id });
  }

  // New files go into the folder open, when the caller may file them.
  const into = $derived(browsing && folder && fieldAccess(slug, "folder").create ? folder : undefined);
</script>

<dialog
  bind:this={el}
  aria-labelledby="{id}-title"
  oncancel={(e) => {
    e.preventDefault();
    onclose();
  }}
>
  <div class="head">
    <h2 id="{id}-title">{t("media.chooseFrom", { label: inline })}</h2>
    {#if can(slug, "create") && sample}
      <!-- Nothing is stored from a sample form: the button says why it's off. -->
      <p class="off">
        <button type="button" disabled aria-describedby="{id}-off"><Icon name="plus" />{t("media.uploadNew")}</button>
        <span id="{id}-off">{sample.writesOff}</span>
      </p>
    {:else if can(slug, "create")}
      <button type="button" aria-expanded={uploading} onclick={() => (uploading = !uploading)}><Icon name="plus" />{t("media.uploadNew")}</button>
    {/if}
  </div>
  {#if uploading}
    <!-- One file at a time for a single field; each upload is chosen as it lands. -->
    <Uploads
      schema={many ? schema : { ...schema, upload: { ...(schema.upload ?? {}), bulkUpload: false } }}
      folder={into}
      onuploaded={(d) => {
        changed++;
        if (d) void choose(d);
      }}
    />
  {/if}
  {#if searchable.length}
    <form role="search" class="search" onsubmit={search}>
      <label class="vh" for="{id}-q">{t("list.search", { label: inline })}</label>
      <input id="{id}-q" name="q" type="search" placeholder={t("list.search", { label: inline })} />
      <button type="submit">{t("list.searchButton")}</button>
    </form>
  {/if}
  {#if browsing && !q.trim()}
    <nav aria-label={t("list.folders.trail")}>
      <ol class="trail">
        <li>
          {#if folder}
            <button type="button" class="link" onclick={() => open(null)}>{t("list.folders.all", { label: inline })}</button>
          {:else}
            <span aria-current="location" tabindex="-1" data-here>{t("list.folders.all", { label: inline })}</span>
          {/if}
        </li>
        {#each crumbs as c, i (c.id)}
          <li>
            <span aria-hidden="true">›</span>
            {#if i < crumbs.length - 1}
              <button type="button" class="link" onclick={() => open(c.id)}>{c.name}</button>
            {:else}
              <span aria-current="location" tabindex="-1" data-here>{c.name}</span>
            {/if}
          </li>
        {/each}
      </ol>
    </nav>
  {/if}
  {#if problem}<p class="field-error" role="alert">{problem}</p>{/if}
  <div class="scroll">
    <ul class="grid" aria-label={t("media.files")} aria-busy={loading}>
      {#each subs as f (f.id)}
        <li>
          <button type="button" class="tile folder" onclick={() => open(f.id)}>
            <span class="preview"><Icon name="folder" /></span>
            <span class="name"><span class="vh">{t("media.folder")}: </span>{f.name}</span>
          </button>
        </li>
      {/each}
      {#each docs as d (d.id)}
        {@const taken = chosen.includes(d.id)}
        {@const thumb = str(d.thumbnailURL)}
        <li>
          <!-- Named by aria-label, not aria-labelledby its own text: that crashed Firefox under axe. -->
          <button type="button" class="tile" aria-label={nameOf(d, taken)} aria-disabled={taken ? "true" : undefined} onclick={() => choose(d)}>
            <span class="preview">
              {#if thumb}
                <img src={thumb} alt={str(d.alt)} loading="lazy" />
              {:else}
                <span class="type">{(/\.([a-z0-9]{1,5})$/i.exec(str(d.filename))?.[1] ?? "file").toUpperCase()}</span>
              {/if}
            </span>
            <span class="name">{str(d.filename) || d.id}{#if taken}<span class="mark"> {t("media.chosen")}</span>{/if}</span>
          </button>
        </li>
      {/each}
    </ul>
    {#if !loading && !docs.length && !subs.length}<p class="none">{t("media.noFiles")}</p>{/if}
    {#if docs.length < total}
      <button type="button" class="more" disabled={loading} onclick={more}>{t("media.showMore")}</button>
    {/if}
  </div>
  <p class="vh" role="status">{said}</p>
  <div class="foot">
    <button type="button" class={many ? "primary" : ""} onclick={onclose}>{many ? t("media.finish") : t("session.cancel")}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(56rem, calc(100vw - 2rem));
    max-height: calc(100vh - 2rem);
    box-sizing: border-box;
    padding: 0;
    border: 1px solid var(--c-border);
    border-radius: 8px;
    background: var(--c-bg);
    color: var(--c-text);
  }
  dialog[open] {
    display: flex;
    flex-direction: column;
  }
  dialog::backdrop {
    background: rgb(17 19 21 / 0.6);
  }
  .head,
  .foot {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: center;
    padding: 1rem 1.25rem;
    background: var(--c-surface);
  }
  .head {
    border-bottom: 1px solid var(--c-line);
  }
  .foot {
    justify-content: flex-end;
    border-top: 1px solid var(--c-line);
  }
  h2 {
    flex: 1;
    margin: 0;
    font-size: 1.25rem;
  }
  .head button {
    display: inline-flex;
    gap: 0.375rem;
    align-items: center;
  }
  dialog > :global(.uploads),
  .search,
  nav,
  dialog > .field-error {
    margin: 1rem 1.25rem 0;
  }
  .search {
    display: flex;
    gap: 0.5rem;
  }
  .trail {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.5rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .trail li {
    display: inline-flex;
    gap: 0.5rem;
    align-items: center;
  }
  [aria-current] {
    font-weight: 600;
  }
  .scroll {
    flex: 1;
    min-height: 8rem;
    overflow-y: auto;
    padding: 1rem 1.25rem;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(8.5rem, 1fr));
    gap: 0.75rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .tile {
    display: flex;
    flex-direction: column;
    width: 100%;
    height: 100%;
    min-height: 0;
    padding: 0 0 0.5rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
    overflow: hidden;
    text-align: left;
  }
  .tile:hover:not([aria-disabled]) {
    border-color: var(--c-accent);
  }
  .tile:focus-visible {
    outline-offset: -2px;
  }
  .tile[aria-disabled] {
    cursor: default;
    border-color: var(--c-accent);
    background: var(--c-accent-soft);
  }
  .preview {
    display: grid;
    place-items: center;
    width: 100%;
    aspect-ratio: 1;
    background: var(--c-bg);
    border-bottom: 1px solid var(--c-line);
    color: var(--c-muted);
  }
  .preview img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .folder .preview :global(svg) {
    width: 2.5rem;
    height: 2.5rem;
    stroke-width: 1.5;
  }
  .type {
    font-size: 1.5rem;
    font-weight: 600;
  }
  .name {
    padding: 0.5rem 0.625rem 0;
    font-size: 0.875rem;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .mark {
    display: block;
    color: var(--c-accent);
    font-weight: 400;
  }
  .none {
    margin: 0;
    color: var(--c-muted);
  }
  .more {
    display: block;
    margin: 1rem auto 0;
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
</style>
