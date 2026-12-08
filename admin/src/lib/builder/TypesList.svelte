<script lang="ts">
  import { onMount } from "svelte";
  import { request } from "#lib/api/client.ts";
  import { follow } from "#lib/api/jobs.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref, newTypeHref } from "#lib/nav.ts";
  import { errorText, session, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Table from "#lib/ui/Table.svelte";
  import { eachLimited, typeRows, type TypeRow } from "./types-list.ts";

  const number = new Intl.NumberFormat("en");
  const clock = new Intl.DateTimeFormat("en", { timeStyle: "short" });

  let rows = $state<TypeRow[]>([]);
  // Collections, the rows whose items are counted; the rest show a dash.
  let counted = $state(new Set<string>());
  let failed = $state<Problem | null>(null);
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
    try {
      const { docs } = await request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections", { signal });
      if (signal.aborted || !session.access) return;
      rows = typeRows(docs, session.access);
      counted = new Set(docs.filter((e) => (e.schema.kind ?? "collection") === "collection").map((e) => e.schema.slug));
      failed = null;
      // A finished change can alter the list, so it's read again once each running one ends.
      for (const r of rows)
        if (r.pending)
          follow(r.pending.id, { signal })
            .catch(() => undefined)
            .then(() => (signal.aborted ? undefined : load(signal)));
      await eachLimited(
        rows.filter((r) => counted.has(r.slug)),
        8,
        async (r) => {
          const answer = await request<{ totalDocs: number }>("GET", `/api/${encodeURIComponent(r.slug)}`, {
            query: { count: true, limit: 1, select: { id: true } },
            signal,
          }).catch(() => undefined);
          if (answer) r.items = answer.totalDocs;
        },
      );
    } catch (e) {
      if (!signal.aborted) failed = errorText(e);
    }
  }

  onMount(() => {
    const stop = new AbortController();
    void load(stop.signal);
    return () => stop.abort();
  });

  function close(focus: boolean) {
    open = false;
    if (focus) toggle?.focus();
  }
</script>

<svelte:window
  onclick={(e) => open && !menu?.contains(e.target as Node) && close(false)}
  onkeydown={(e) => open && e.key === "Escape" && close(true)}
/>

<main>
  <div class="head">
    <h1>{t("nav.contentTypes")}</h1>
    <div class="add" bind:this={menu}>
      <button type="button" class="primary" aria-expanded={open} aria-controls="add-type" bind:this={toggle} onclick={() => (open = !open)}>
        {t("dashboard.addNew")}<span aria-hidden="true" class="caret">▾</span>
      </button>
      <ul id="add-type" hidden={!open}>
        <li><a href={newTypeHref("collection")}>{t("types.add.collection")}</a></li>
        <li><a href={newTypeHref("global")}>{t("types.add.global")}</a></li>
        <li><a href={newTypeHref("block")}>{t("types.add.block")}</a></li>
      </ul>
    </div>
  </div>

  {#if failed}
    <Banner text={failed.text} requestId={failed.requestId} />
  {:else}
    <Table label={t("nav.contentTypes")} {columns} {rows} key={(r) => r.slug}>
      {#snippet row(r: TypeRow)}
        <td class="name">{r.name}</td>
        <td>
          {r.what}
          {#if r.pending}<span class="pending">{t("types.changing", { time: clock.format(new Date(r.pending.runAt)) })}</span>{/if}
        </td>
        <td class="num">{number.format(r.fields)}</td>
        <td class="num">{counted.has(r.slug) ? (r.items === null ? "" : number.format(r.items)) : "–"}</td>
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
  .name {
    font-weight: 600;
    /* Not `anywhere`: that lets a narrow table split "Articles" mid-word; the table scrolls instead. */
    overflow-wrap: break-word;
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
