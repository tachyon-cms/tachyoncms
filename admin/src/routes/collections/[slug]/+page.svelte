<script lang="ts">
  import { tick } from "svelte";
  import { goto } from "$app/navigation";
  import { page } from "$app/state";
  import { request } from "#lib/api/client.ts";
  import { t } from "#lib/i18n/t.ts";
  import Cell from "#lib/list/Cell.svelte";
  import { BUILT_INS, columnsFor, fieldOf, sortable } from "#lib/list/columns.ts";
  import { forSchema, listQuery, listState, listUrl, pageSizes, searchFields, STATUSES, type ListState } from "#lib/list/query.ts";
  import { adminHref, listHref } from "#lib/nav.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import { titleField, titleOf } from "#lib/schema/title.ts";
  import { can, errorText, fieldAccess, session, type Problem } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Pager from "#lib/ui/Pager.svelte";
  import Table, { type Column } from "#lib/ui/Table.svelte";

  type Doc = { id: string } & Record<string, unknown>;
  type Answer = { docs: Doc[]; totalDocs: number };

  const builtIn: Record<string, string> = {
    id: t("list.column.id"),
    createdAt: t("list.column.createdAt"),
    updatedAt: t("list.column.updatedAt"),
    status: t("list.column.status"),
  };
  const tabNames: Record<string, string> = {
    all: t("list.tab.all"),
    published: t("list.tab.published"),
    draft: t("list.tab.draft"),
    scheduled: t("list.tab.scheduled"),
  };
  const tabs = ["all", ...STATUSES] as const;
  const numbers = new Intl.NumberFormat("en");

  const slug = $derived(page.params.slug ?? "");
  // Hidden collections still open by address; globals, blocks and unknown slugs don't.
  const schema = $derived(
    session.schemas.find((e) => e.schema.slug === slug && (e.schema.kind ?? "collection") === "collection" && can(slug, "read"))
      ?.schema,
  );
  // Built-ins are on every document; a field shows only when the caller may read it.
  const readable = (name: string) => BUILT_INS.includes(name) || fieldAccess(slug, name.split(".")[0]).read;
  const label = $derived(schema ? labelOf(schema) : { singular: "", plural: "" });
  // In a sentence: "No articles yet", but "No FAQs yet".
  const inline = $derived(/^.[a-z]/.test(label.plural) ? label.plural.charAt(0).toLowerCase() + label.plural.slice(1) : label.plural);
  const readDrafts = $derived(!!schema?.versions?.drafts && can(slug, "readDrafts"));
  // What the address asks for, less what this collection can't take (a page size it doesn't
  // offer, a sort it can't do, a tab where there are no drafts).
  const list = $derived(schema ? forSchema(schema, listState(page.url), readDrafts, readable) : listState(page.url));
  const columns = $derived(schema ? columnsFor(schema).filter(readable) : []);
  const title = $derived(schema && titleField(schema));
  // The title links to the edit screen; without a title column, the first column does.
  const linkColumn = $derived(title && columns.includes(title) ? title : columns[0]);
  const searchable = $derived(schema ? searchFields(schema).filter(readable) : []);
  const sizes = $derived(schema ? pageSizes(schema) : { limits: [], defaultLimit: 10 });
  const filtered = $derived(!!(list.search || list.where || list.status));
  const mayCreate = $derived(can(slug, "create"));
  const mayTrash = $derived(can(slug, "delete"));

  // Each answer is tagged with its collection, so another collection's rows never show
  // while this one's load.
  let answer = $state<Answer & { slug: string }>();
  const rows = $derived(answer?.slug === slug ? answer : undefined);
  let counts = $state<Record<string, number>>({});
  let error = $state<Problem>();
  let trashed = $state<{ slug: string; id: string; title: string; restored?: boolean }>();
  // Bumped after a trash or an undo, so the rows and counts are read again.
  let changed = $state(0);
  // A trash or an undo on its way, so neither is sent twice.
  let busy = $state(false);
  let heading = $state<HTMLElement>();
  let searchBox = $state<HTMLInputElement>();
  // Back, Clear and a tab put the box's text back in step with the address.
  $effect(() => {
    if (searchBox) searchBox.value = list.search;
  });

  const go = (s: Partial<ListState>) => listHref(slug, listUrl({ ...list, ...s }));

  const fail = (e: unknown) => {
    if (e instanceof DOMException && e.name === "AbortError") return;
    // A changed content model has its own banner, with the reload that fixes it.
    if (!session.modelChanged) error = errorText(e);
  };

  $effect(() => {
    void changed;
    if (!schema) return;
    const ctl = new AbortController();
    const query = listQuery(schema, list, readDrafts, readable);
    const [at, from] = [list.page, slug];
    error = undefined;
    request<Answer>("GET", `/api/${slug}`, { query, signal: ctl.signal })
      .then((a) => {
        const again = answer?.slug === from;
        answer = { ...a, slug: from };
        // A link that held focus can go with the reload (Next onto the last page, Clear);
        // focus then lands on the heading rather than the whole page (WCAG 2.4.3).
        if (again) void tick().then(() => document.activeElement === document.body && heading?.focus({ preventScroll: true }));
        // Past the last page (its last row trashed, say): go to the last one there is.
        const last = Math.ceil(a.totalDocs / query.limit!);
        if (!a.docs.length && last && at > last) void goto(go({ page: last }), { replaceState: true });
      })
      .catch(fail);
    return () => ctl.abort();
  });

  // The tabs count the whole collection, as WordPress's do, not what the search finds.
  $effect(() => {
    void changed;
    if (!schema || !readDrafts) return;
    const ctl = new AbortController();
    counts = {};
    for (const s of tabs) {
      const where = s === "all" ? undefined : { _status: { equals: s } };
      request<{ totalDocs: number }>("GET", `/api/${slug}`, {
        query: { limit: 1, count: true, draft: true, where, select: { id: true } },
        signal: ctl.signal,
      })
        .then((a) => (counts[s] = a.totalDocs))
        .catch(fail);
    }
    return () => ctl.abort();
  });

  function header(c: string): Column {
    const field = schema && fieldOf(schema, c);
    const text = field ? fieldLabel(field) : (builtIn[c] ?? c);
    if (!schema || !sortable(schema, c)) return { key: c, label: text };
    const now = list.sort ?? "-updatedAt";
    const sort = now === c ? "ascending" : now === `-${c}` ? "descending" : undefined;
    return { key: c, label: text, sort, href: go({ sort: sort === "ascending" ? `-${c}` : c, page: 1 }) };
  }

  function search(e: SubmitEvent) {
    e.preventDefault();
    const q = String(new FormData(e.currentTarget as HTMLFormElement).get("search") ?? "").trim();
    void goto(go({ search: q, page: 1 }), { reset: false });
  }

  async function trash(doc: Doc) {
    if (busy) return;
    busy = true;
    error = undefined;
    try {
      await request("DELETE", `/api/${slug}/${encodeURIComponent(doc.id)}`);
      trashed = { slug, id: doc.id, title: schema ? titleOf(schema, doc) : doc.id };
      changed++;
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }

  async function undo() {
    if (!trashed || busy) return;
    busy = true;
    error = undefined;
    try {
      await request("POST", `/api/${trashed.slug}/trash/${encodeURIComponent(trashed.id)}/restore`);
      trashed.restored = true;
      changed++;
    } catch (e) {
      fail(e);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:head>
  <title>{schema ? label.plural : t("errors.notFound")} · {t("app.title")}</title>
</svelte:head>

<main>
  {#if !schema}
    <h1>{t("errors.notFound")}</h1>
  {:else}
    <div class="head">
      <h1 tabindex="-1" bind:this={heading}>{label.plural}</h1>
      {#if mayCreate}
        <a class="button" href={adminHref("collections", slug, "new")}>{t("dashboard.addNew")}</a>
      {/if}
    </div>
    {#if schema.admin?.description}<p class="description">{schema.admin.description}</p>{/if}

    <div class="bar">
      {#if readDrafts}
        <nav aria-label={t("list.tabs")}>
          <ul>
            {#each tabs as s (s)}
              <li>
                <a
                  data-sveltekit-reset="false"
                  href={go({ status: s === "all" ? undefined : s, page: 1 })}
                  aria-current={(list.status ?? "all") === s ? "page" : undefined}
                >
                  {tabNames[s]}
                  <span class="count">({counts[s] === undefined ? "…" : numbers.format(counts[s])})</span>
                </a>
              </li>
            {/each}
          </ul>
        </nav>
      {/if}
      {#if searchable.length}
          <form role="search" onsubmit={search}>
            <label class="vh" for="list-search">{t("list.search", { label: inline })}</label>
            <input id="list-search" name="search" type="search" bind:this={searchBox} />
            <button type="submit">{t("list.searchButton")}</button>
          </form>
      {/if}
    </div>

    <!-- Says how many there are after a search, a tab or a page change, as focus stays put. -->
    <p class="vh" role="status">{rows ? t("list.items", { count: rows.totalDocs }) : ""}</p>
    {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
    {#if trashed?.slug === slug}
      <Banner
        tone="info"
        text={trashed.restored ? t("list.restored", { title: trashed.title }) : t("list.trashed", { title: trashed.title })}
      >
        {#if !trashed.restored}<button type="button" disabled={busy} onclick={undo}>{t("list.undo")}</button>{/if}
      </Banner>
    {/if}

    {#if rows && rows.totalDocs === 0}
      <div class="empty">
        {#if filtered}
          <p>{t("list.noMatch", { label: inline })}</p>
          <a class="button" data-sveltekit-reset="false" href={go({ search: "", where: undefined, status: undefined, page: 1 })}>{t("list.clear")}</a>
        {:else}
          <p>{t("list.empty", { label: inline })}</p>
          {#if mayCreate}
            <a class="button" href={adminHref("collections", slug, "new")}>{t("dashboard.addNew")}</a>
          {/if}
        {/if}
      </div>
    {:else if rows}
      <Table label={label.plural} columns={columns.map(header)} rows={rows.docs} key={(d) => d.id}>
        {#snippet row(doc: Doc)}
          {#each columns as c (c)}
            {#if c === linkColumn}
              {@const name = titleOf(schema, doc)}
              <td class="title">
                <a class="name" href={adminHref("collections", slug, doc.id)}>
                  {#if c === title}{name}{:else}<Cell {schema} column={c} {doc} />{/if}
                </a>
                <div class="actions">
                  <a href={adminHref("collections", slug, doc.id)}>{t("list.edit")}</a>
                  {#if mayTrash}
                    <span aria-hidden="true">|</span>
                    <button type="button" class="link" disabled={busy} onclick={() => trash(doc)}>
                      {t("list.trash")}<span class="vh"> {name}</span>
                    </button>
                  {/if}
                </div>
              </td>
            {:else}
              <td class="cell"><Cell {schema} column={c} {doc} /></td>
            {/if}
          {/each}
        {/snippet}
      </Table>
      <Pager
        total={rows.totalDocs}
        page={list.page}
        limit={list.limit ?? sizes.defaultLimit}
        limits={sizes.limits}
        href={(p, l) => go({ page: p, limit: l === sizes.defaultLimit ? undefined : l })}
      />
    {/if}
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem;
    align-items: center;
  }
  h1 {
    margin: 0;
    font-size: 1.5rem;
    overflow-wrap: anywhere;
  }
  .button {
    display: inline-flex;
    align-items: center;
    box-sizing: border-box;
    text-decoration: none;
  }
  .description {
    margin: 0.25rem 0 0;
    color: var(--c-muted);
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.75rem 1.5rem;
    align-items: center;
    justify-content: space-between;
    margin: 1rem 0;
  }
  nav ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 1rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  nav a {
    display: inline-flex;
    gap: 0.25rem;
    align-items: center;
    min-height: 1.5rem;
  }
  nav a[aria-current="page"] {
    color: var(--c-text);
    font-weight: 600;
    text-decoration: none;
  }
  .count {
    color: var(--c-muted);
  }
  form {
    display: flex;
    gap: 0.5rem;
    flex: 0 1 22rem;
    min-width: 0;
  }
  form input {
    min-width: 0;
  }
  .empty {
    padding: 2rem 1rem;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
    text-align: center;
  }
  .empty p {
    margin: 0 0 1rem;
  }
  .title {
    min-width: 12rem;
    overflow-wrap: anywhere;
  }
  .name {
    font-weight: 600;
  }
  /* Text cells keep to one line. */
  .cell {
    max-width: 16rem;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .actions {
    display: flex;
    gap: 0.5rem;
    align-items: center;
    margin-top: 0.25rem;
    font-size: 0.875rem;
  }
  .actions a,
  .link {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
  }
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-danger);
    text-decoration: underline;
  }
  /* Row actions show on hover and on focus within the row, and always on a narrow screen. */
  @media (min-width: 960px) and (hover: hover) {
    :global(tr):not(:hover):not(:focus-within) .actions {
      opacity: 0;
    }
  }
</style>
