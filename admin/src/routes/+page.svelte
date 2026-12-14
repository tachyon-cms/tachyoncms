<script lang="ts">
  import { onMount } from "svelte";
  import type { ResolvedPathname } from "$app/types";
  import { request } from "#lib/api/client.ts";
  import { ago } from "#lib/i18n/ago.ts";
  import { t } from "#lib/i18n/t.ts";
  import { docHref, listHref, navItems, newTypeHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { titleField, titleOf } from "#lib/schema/title.ts";
  import { can, errorText, session, type Problem, type Schema } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import Starter from "#lib/setup/Starter.svelte";
  import { ownsNothing } from "#lib/setup/starter.ts";

  type Doc = { id: string; updatedAt: string } & Record<string, unknown>;
  type Recent = { href: ResolvedPathname; title: string; type: string; updatedAt: string };

  // Only the first 8 sidebar collections the user can read, so a large install doesn't send
  // dozens of requests; the sidebar reaches the rest (D10).
  // Derived, so the panels fill in once the Blog starter has made its collections.
  const shown = $derived(
    navItems(session.schemas, session.access)
      .map((item) => session.schemas.find((e) => listHref(e.schema.slug) === item.href)?.schema)
      .filter((s): s is Schema => !!s && can(s.slug, "read"))
      .slice(0, 8),
  );

  // The install hint is for an install with no collections of its own, not for a user who can
  // read none of them.
  const noCollections = $derived(!session.schemas.some((e) => !e.builtin && (e.schema.kind ?? "collection") === "collection"));
  // The starter is offered only to who may change schemas (an Admin), on an install with
  // nothing of its own.
  const offerStarter = $derived(!!session.access?.schemas && ownsNothing(session.schemas));
  let applying = $state(false);
  let attempt = $state(0);
  const number = new Intl.NumberFormat("en");
  let counts = $state<Record<string, number>>({});
  let recent = $state<Recent[]>();
  let error = $state<Problem>();
  // The empty-install text holds a command in backticks, shown as code; an Admin's holds its
  // two actions in brackets.
  const empty = t("dashboard.empty").split("`");
  const [emptyLead, createType, or, template, end] = t("dashboard.emptyAdmin").split(/[[\]]/);

  // A changed content model has its own banner, with the reload that fixes it.
  const fail = (e: unknown) => {
    if (!session.modelChanged) error ??= errorText(e);
  };

  async function latest(s: Schema): Promise<Recent[]> {
    const field = titleField(s);
    const { docs } = await request<{ docs: Doc[] }>("GET", `/api/${s.slug}`, {
      query: {
        limit: 5,
        sort: "-updatedAt",
        depth: 0,
        // A title through a relationship (`author.name`) isn't a field select can name.
        select: { updatedAt: true, ...(field && !field.includes(".") ? { [field]: true } : {}) },
        draft: (!!s.versions?.drafts && can(s.slug, "readDrafts")) || undefined,
      },
    });
    const { singular } = labelOf(s);
    return docs.map((d) => ({
      href: docHref(s.slug, d.id),
      title: titleOf(s, d),
      type: singular,
      updatedAt: d.updatedAt,
    }));
  }

  function load() {
    for (const s of shown) {
      request<{ totalDocs: number }>("GET", `/api/${s.slug}`, { query: { limit: 1, count: true, select: { id: true } } })
        .then((r) => (counts[s.slug] = r.totalDocs))
        .catch(fail);
    }
    void Promise.all(shown.map((s) => latest(s).catch((e) => (fail(e), []))))
      .then((lists) => (recent = lists.flat().sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt)).slice(0, 10)));
  }

  onMount(load);
</script>

<svelte:head>
  <title>{t("dashboard.heading")} · {t("app.title")}</title>
</svelte:head>

<main>
  <h1>{t("dashboard.heading")}</h1>
  {#if error}<Banner text={error.text} requestId={error.requestId} />{/if}
  {#if applying}
    <!-- Kept up after it ends, so what was skipped or what failed stays on screen. -->
    <div class="starter">
      {#key attempt}
        <Starter onended={() => !noCollections && load()}>
          {#snippet children(r)}
            {#if r.error}<button type="button" onclick={() => attempt++}>{t("errors.retry")}</button>{/if}
          {/snippet}
        </Starter>
      {/key}
    </div>
  {/if}
  {#if noCollections}
    {#if session.access?.schemas}
      <!-- shortcut: until step 19 the link goes to the Content types list, and until step 20
           the template button applies the Blog starter, as it always has. While the starter
           runs, neither is offered. -->
      <p>
        {emptyLead}{#if applying}{createType}{:else}<a href={newTypeHref("collection")}>{createType}</a>{/if}{#if offerStarter && !applying}{or}<button
            class="inline"
            type="button"
            onclick={() => (applying = true)}>{template}</button
          >{/if}{end}
      </p>
    {:else}
      <p>{#each empty as part, i (i)}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}</p>
    {/if}
  {:else}
    <div class="panels">
      <!-- aria-label, not aria-labelledby: Firefox's content process crashed when axe read a
           region named by a heading here. -->
      <section aria-label={t("dashboard.glance")}>
        <h2>{t("dashboard.glance")}</h2>
        <ul>
          {#each shown as s (s.slug)}
            {@const label = labelOf(s)}
            {@const count = counts[s.slug]}
            <li>
              <a href={listHref(s.slug)}>
                {count === undefined
                  ? label.plural
                  : t("dashboard.count", { count: number.format(count), label: count === 1 ? label.singular : label.plural })}
              </a>
              {#if can(s.slug, "create")}
                <span aria-hidden="true">·</span>
                <a href={docHref(s.slug, "new")}>
                  {s.upload ? t("dashboard.upload") : t("dashboard.addNew")}
                </a>
              {/if}
            </li>
          {/each}
        </ul>
      </section>
      <section aria-label={t("dashboard.recent")}>
        <h2>{t("dashboard.recent")}</h2>
        {#if recent?.length === 0}
          <p class="hint">{t("dashboard.noRecent")}</p>
        {:else if recent}
          <ul>
            {#each recent as doc (doc.href)}
              <li>
                <a href={doc.href}>{doc.title}</a>
                <span class="meta">{doc.type}</span>
                <time class="meta" datetime={doc.updatedAt}>{ago(doc.updatedAt)}</time>
              </li>
            {/each}
          </ul>
        {/if}
      </section>
    </div>
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
  }
  h1 {
    margin: 0 0 1rem;
    font-size: 1.5rem;
  }
  /* The template action reads as part of the sentence, like the link before it. */
  .inline {
    min-height: 1.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  .starter {
    max-width: 30rem;
    margin-bottom: 1rem;
  }
  .panels {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 20rem), 1fr));
    gap: 1rem;
    align-items: start;
  }
  section {
    padding: 1rem;
    background: var(--c-surface);
    border: 1px solid var(--c-line);
    border-radius: 8px;
  }
  h2 {
    margin: 0 0 0.5rem;
    font-size: 1rem;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: baseline;
    padding: 0.25rem 0;
    min-height: 1.5rem;
  }
  li a:first-child {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  [aria-hidden] {
    color: var(--c-muted);
  }
  .meta {
    color: var(--c-muted);
    font-size: 0.875rem;
  }
</style>
