<script lang="ts">
  import { page } from "$app/state";
  import { request } from "#lib/api/client.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref, typesHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { errorText, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import AddField from "./AddField.svelte";
  import { createDraft, type Draft } from "./draft.svelte.ts";
  import { namesAt, reservedAt } from "./types.ts";

  // The page both `new/` and `edit/[slug]/` mount: with a slug, the stored type; without, a
  // fresh one of `kind` that step 19's create flow saves (pre-flight M13).
  let { slug, kind = "collection" }: { slug?: string; kind?: "collection" | "global" | "block" } = $props();

  // The draft, and every schema for link targets, shared blocks and dependents (D3).
  let loaded = $state<{ draft: Draft; world: SchemaEntry[] }>();
  const draft = $derived(loaded?.draft);
  let failed = $state<Problem | null>(null);
  let missing = $state(false);
  let adding = $state(false);

  const tab = $derived(page.url.searchParams.get("tab") === "settings" ? "settings" : "fields");
  const name = $derived.by(() => {
    if (!draft) return "";
    const { singular, plural } = labelOf(draft.schema);
    return draft.schema.kind === "global" || draft.schema.kind === "block" ? singular : plural;
  });

  // Fresh, not the page-load copy (D3): another Admin may have saved since.
  $effect(() => {
    const stop = new AbortController();
    const signal = stop.signal;
    Promise.all([
      slug ? request<SchemaEntry>("GET", `/api/admin/collections/${encodeURIComponent(slug)}`, { signal }) : null,
      request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections", { signal }),
    ]).then(
      ([entry, list]) => (loaded = { draft: entry ? createDraft(entry) : createDraft(null, { slug: "", kind, fields: [] }), world: list.docs }),
      (e) => {
        if (stop.signal.aborted) return;
        if (e instanceof ApiError && e.status === 404) missing = true;
        else failed = errorText(e);
      },
    );
    return () => stop.abort();
  });
</script>

<main>
  {#if missing}
    <h1>{t("errors.notFound")}</h1>
    <p><a href={typesHref()}>{t("nav.contentTypes")}</a></p>
  {:else if failed}
    <h1>{t("nav.contentTypes")}</h1>
    <Banner text={failed.text} requestId={failed.requestId} />
  {:else if !slug}
    <h1>{t("dashboard.addNew")}</h1>
  {:else}
    <h1>{draft ? t("builder.title", { name }) : t("nav.contentTypes")}</h1>
    {#if draft}
      <nav aria-label={t("types.editFields")}>
        <a href={builderHref(slug, { tab: "fields" })} aria-current={tab === "fields" ? "page" : undefined}>{t("builder.tab.fields")}</a>
        <a href={builderHref(slug, { tab: "settings" })} aria-current={tab === "settings" ? "page" : undefined}>{t("builder.tab.settings")}</a>
      </nav>
      <!-- shortcut: Fields has only Add field until step 12.2's field list; step 17 fills Settings. -->
      <section aria-label={tab === "settings" ? t("builder.tab.settings") : t("builder.tab.fields")}>
        {#if tab === "fields" && loaded}
          {@const fields = draft.schema.fields}
          <button type="button" class="add" onclick={() => (adding = true)}><span aria-hidden="true">+</span> {t("builder.add.submit")}</button>
          {#if adding}
            <AddField
              place={{ top: draft.schema.kind !== "block", inList: draft.schema.kind === "block", global: draft.schema.kind === "global" }}
              world={loaded.world}
              taken={[...namesAt(fields), ...reservedAt(draft.schema, fields)]}
              to={name}
              schema={draft.schema}
              list={fields}
              onadd={(f) => {
                fields.push(f);
                adding = false;
              }}
              onclose={() => (adding = false)}
            />
          {/if}
        {/if}
      </section>
    {/if}
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
  }
  h1 {
    margin: 0 0 1rem;
    font-size: 1.5rem;
    overflow-wrap: anywhere;
  }
  nav {
    display: flex;
    border-bottom: 1px solid var(--c-line);
  }
  nav a {
    display: inline-block;
    min-height: 1.5rem;
    padding: 0.5rem 1rem;
    margin-bottom: -1px;
    color: var(--c-muted);
    text-decoration: none;
    border-bottom: 3px solid transparent;
  }
  nav a:hover {
    color: var(--c-text);
  }
  .add {
    margin-top: 1rem;
  }
  nav a[aria-current="page"] {
    color: var(--c-text);
    font-weight: 600;
    border-bottom-color: var(--c-accent);
  }
</style>
