<script lang="ts">
  import { onMount, tick } from "svelte";
  import { goto, replaceState } from "$app/navigation";
  import { page } from "$app/state";
  import { SvelteSet } from "svelte/reactivity";
  import { request } from "#lib/api/client.ts";
  import { follow } from "#lib/api/jobs.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref, newTypeHref, typesHref } from "#lib/nav.ts";
  import { errorText, session, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Table from "#lib/ui/Table.svelte";
  import { eachLimited, typeRows, type TypeRow } from "./types-list.ts";

  const number = new Intl.NumberFormat("en");
  const clock = new Intl.DateTimeFormat("en", { timeStyle: "short" });
  const day = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });
  /** When a change started: the time, with the date unless it's today. */
  const started = (at: string) => {
    const d = new Date(at);
    return (d.toDateString() === new Date().toDateString() ? clock : day).format(d);
  };

  let rows = $state<TypeRow[]>([]);
  // The site's own collections, the rows whose items are counted; the rest show a dash.
  let counted = $state(new Set<string>());
  // Counts that failed, shown as a dash too.
  let uncounted = $state(new Set<string>());
  // Jobs already followed: a reload lists a running one again, and it's followed once.
  const followed = new SvelteSet<string>();
  // Each load's number; an answer to an older one is dropped.
  let run = 0;
  let failed = $state<Problem | null>(null);
  // A content type deleted on its way here (D16): read once, then taken off the history entry,
  // so Back to it later doesn't say it again.
  let deleted = $state("");
  $effect(() => {
    const said = page.state.deleted;
    if (!said) return;
    deleted = said;
    // Same address, so `resolve` has nothing to add.
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    void goto(page.url.href, { shallow: true, replace: true, state: {} });
  });
  // The template dialog (D4), loaded when first opened so this screen doesn't carry the
  // templates; the dashboard's link opens it with `?template`. It shows once the list has loaded,
  // so its clash check never runs against nothing.
  let Templates = $state<typeof import("./Templates.svelte").default>();
  let templates = $state(false);
  let templateButton = $state<HTMLButtonElement>();
  let schemas = $state<SchemaEntry[]>();
  let stop: AbortController | undefined;
  async function showTemplates() {
    Templates ??= (await import("./Templates.svelte")).default;
    templates = true;
  }
  async function hideTemplates(changed: boolean) {
    templates = false;
    // Once the modal is gone: until then the page behind it is inert.
    await tick();
    templateButton?.focus();
    // Taken off the address, so a reload doesn't open it again.
    if (page.url.searchParams.has("template")) replaceState(typesHref(), {});
    if (changed && stop) void load(stop.signal);
  }
  let open = $state(false);
  let menu = $state<HTMLElement>();
  let toggle = $state<HTMLButtonElement>();

  const columns = [
    { key: "name", label: t("types.col.name") },
    { key: "what", label: t("types.col.what") },
    { key: "fields", label: t("types.col.fields") },
    { key: "items", label: t("types.col.items") },
    { key: "edit", label: "" },
  ];

  async function load(signal: AbortSignal) {
    const mine = ++run;
    try {
      const { docs } = await request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections", { signal });
      if (signal.aborted || mine !== run || !session.access) return;
      schemas = docs;
      rows = typeRows(docs, session.access);
      counted = new Set(docs.filter((e) => !e.builtin && (e.schema.kind ?? "collection") === "collection").map((e) => e.schema.slug));
      uncounted = new Set();
      failed = null;
      // A finished change can alter the list, so it's read again once each running one ends.
      for (const r of rows)
        if (r.pending && !followed.has(r.pending.id)) {
          const id = r.pending.id;
          followed.add(id);
          // Ended or failed: forget it, so the reload follows it again if it's still running.
          follow(id, { signal })
            .catch(() => undefined)
            .then(() => {
              followed.delete(id);
              if (!signal.aborted) void load(signal);
            });
        }
      await eachLimited(
        rows.filter((r) => counted.has(r.slug)),
        8,
        async (r) => {
          if (mine !== run) return;
          const answer = await request<{ totalDocs: number }>("GET", `/api/${encodeURIComponent(r.slug)}`, {
            query: { count: true, limit: 1, select: { id: true } },
            signal,
          }).catch(() => undefined);
          if (mine !== run) return;
          if (answer) r.items = answer.totalDocs;
          else uncounted = new Set([...uncounted, r.slug]);
        },
      );
    } catch (e) {
      if (!signal.aborted && mine === run) failed = errorText(e);
    }
  }

  onMount(() => {
    stop = new AbortController();
    void load(stop.signal);
    if (page.url.searchParams.has("template")) void showTemplates();
    return () => stop?.abort();
  });

  function close(focus: boolean) {
    open = false;
    if (focus) toggle?.focus();
  }
</script>

<svelte:window
  onclick={(e) => open && !menu?.contains(e.target as Node) && close(false)}
  onkeydown={(e) => open && e.key === "Escape" && close(!!menu?.contains(document.activeElement))}
/>

<main>
  <div class="head">
    <h1>{t("nav.contentTypes")}</h1>
    <div class="add" bind:this={menu} onfocusout={(e) => open && e.relatedTarget instanceof Node && !menu?.contains(e.relatedTarget) && close(false)}>
      <button type="button" class="primary" aria-expanded={open} aria-controls="add-type" bind:this={toggle} onclick={() => (open = !open)}>
        {t("dashboard.addNew")}<span aria-hidden="true" class="caret">▾</span>
      </button>
      <ul id="add-type" hidden={!open}>
        <li><a href={newTypeHref("collection")}>{t("types.add.collection")}</a></li>
        <li><a href={newTypeHref("global")}>{t("types.add.global")}</a></li>
        <li><a href={newTypeHref("block")}>{t("types.add.block")}</a></li>
      </ul>
    </div>
    <button type="button" bind:this={templateButton} onclick={showTemplates}>{t("types.template")}</button>
  </div>
  {#if templates && Templates && schemas}<Templates {schemas} onclose={hideTemplates} />{/if}

  {#if deleted}<Banner tone="info" text={deleted} />{/if}
  {#if failed}
    <Banner text={failed.text} requestId={failed.requestId} />
  {:else}
    <Table label={t("nav.contentTypes")} {columns} {rows} key={(r) => r.slug}>
      {#snippet row(r: TypeRow)}
        <th scope="row" class="name"><a href={builderHref(r.slug, { tab: "fields" })}>{r.name}</a></th>
        <td>
          {r.what}
          {#if r.pending}<span class="pending">{t("types.changing", { time: started(r.pending.runAt) })}</span>{/if}
        </td>
        <td class="num">{number.format(r.fields)}</td>
        <td class="num">{!counted.has(r.slug) || uncounted.has(r.slug) ? "–" : r.items === null ? "" : number.format(r.items)}</td>
        <td class="edit"><a href={builderHref(r.slug, { tab: "fields" })}>{t("types.editFields")}</a></td>
      {/snippet}
    </Table>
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
    margin-bottom: 1rem;
  }
  h1 {
    margin: 0;
    font-size: 1.5rem;
  }
  .add {
    position: relative;
  }
  .caret {
    margin-left: 0.5rem;
  }
  ul {
    position: absolute;
    z-index: 5;
    top: calc(100% + 0.25rem);
    left: 0;
    width: max-content;
    max-width: calc(100vw - 2rem);
    margin: 0;
    padding: 0.25rem 0;
    list-style: none;
    background: var(--c-surface);
    border: 1px solid var(--c-border);
    border-radius: 4px;
    box-shadow: 0 4px 12px rgb(0 0 0 / 0.12);
  }
  ul a {
    display: block;
    padding: 0.5rem 1rem;
    min-height: 1.5rem;
    color: inherit;
    text-decoration: none;
    white-space: normal;
  }
  ul a:hover,
  ul a:focus-visible {
    background: var(--c-accent-soft);
    text-decoration: underline;
  }
  /* A row header, styled as the table's own cells are (Table.svelte). */
  .name {
    padding: 0.5rem 0.75rem;
    border-bottom: 1px solid var(--c-line);
    vertical-align: top;
    font-weight: 600;
    text-align: left;
    /* Not `anywhere`: that lets a narrow table split "Articles" mid-word; the table scrolls instead. */
    overflow-wrap: break-word;
  }
  :global(tbody tr:last-child) .name {
    border-bottom: 0;
  }
  .name a {
    display: inline-block;
    min-height: 1.5rem;
  }
  .pending {
    display: block;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .num {
    font-variant-numeric: tabular-nums;
  }
  .edit {
    text-align: right;
    white-space: nowrap;
  }
  .edit a {
    display: inline-block;
    min-height: 1.5rem;
  }
</style>
