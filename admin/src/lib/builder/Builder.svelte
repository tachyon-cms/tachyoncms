<script lang="ts">
  import "./text.ts";
  import { tick } from "svelte";
  import { beforeNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { request } from "#lib/api/client.ts";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { follow } from "#lib/api/jobs.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref, newTypeHref, typesHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { errorText, type Field, type Problem, type Schema, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import { checkSchema } from "./checks.ts";
  import { setBuilder, type BuilderContext } from "./context.ts";
  import { createDraft, type Draft } from "./draft.svelte.ts";
  import FieldList from "./FieldList.svelte";
  import { nameOf } from "./moves.ts";
  import { sectionIds, sectionOf, sectionTitle } from "./types.ts";
  import Removed from "./Removed.svelte";
  import { startedAt } from "./text.ts";

  // The page both `new/` and `edit/[slug]/` mount: with a slug, the stored type; without, a
  // fresh one of `kind` that step 19's create flow saves (pre-flight M13).
  let { slug, kind = "collection" }: { slug?: string; kind?: "collection" | "global" | "block" } = $props();

  // The draft, and every schema for link targets, shared blocks and dependents (D3).
  let loaded = $state<{ draft: Draft; world: SchemaEntry[]; entry: SchemaEntry | null }>();
  const draft = $derived(loaded?.draft);
  let failed = $state<Problem | null>(null);
  let missing = $state(false);
  // A new type's names form, off the builder's own code, and the list it checks the slug against.
  let NewType = $state<typeof import("./NewType.svelte").default>();
  let others = $state<SchemaEntry[]>();
  $effect(() => {
    if (!slug && !NewType) void import("./NewType.svelte").then((m) => (NewType = m.default));
  });
  /** A tab of this page: the stored type's builder, or the create route until it's saved. */
  const here = (tab: "fields" | "settings" | "view") => (slug ? builderHref(slug, { tab }) : newTypeHref(kind, tab));

  const tab = $derived.by(() => {
    const asked = page.url.searchParams.get("tab");
    return asked === "settings" || asked === "view" ? asked : "fields";
  });
  // The editor view draws step 1's editors, so it loads on its own, off the builder's own code.
  // Not {#await}: that would add the await block to the runtime every route, sign-in too, loads.
  let EditorView = $state<typeof import("./EditorView.svelte").default>();
  void import("./EditorView.svelte").then((m) => (EditorView = m.default));
  // The review too, on the first [Review and save]; it stays mounted after, following any job.
  let ReviewDialog = $state<typeof import("./ReviewDialog.svelte").default>();
  let reviewer = $state<{ start: () => void }>();
  let reviewButton = $state<HTMLButtonElement>();
  let summaryEl = $state<HTMLElement>();
  let noticeEl = $state<HTMLElement>();
  let heading = $state<HTMLElement>();
  // A 422's errors from the server (D11), shown with the client's until the next review.
  // Each placed on its field as it arrives, so a move after doesn't land it on another row.
  let refused = $state<{ path: string; message: string; field?: Field }[]>([]);
  // What the last save said, and whether a change is running: the builder is read-only then (D12).
  let notice = $state("");
  let running = $state(false);
  // This draft's own save is running as a job: leaving loses nothing then (D12).
  let saving = $state(false);
  let pending = $state<SchemaEntry["pendingJob"]>();
  let reloads = $state(0);
  const locked = $derived(running || !!pending);
  // The Settings tab too, off the builder's own code, once it's asked for.
  let SettingsTab = $state<typeof import("./settings/SettingsTab.svelte").default>();
  $effect(() => {
    if (tab === "settings" && !SettingsTab) void import("./settings/SettingsTab.svelte").then((m) => (SettingsTab = m.default));
  });
  const name = $derived.by(() => {
    if (!draft) return "";
    const { singular, plural } = labelOf(draft.schema);
    return draft.schema.kind === "global" || draft.schema.kind === "block" ? singular : plural;
  });

  // The open row (one at a time, D5), and what the live region says.
  let selected = $state<Field | null>(null);
  let said = $state("");
  let drag = $state<BuilderContext["drag"]>(null);
  let menu = $state<Field | null>(null);
  let root = $state<HTMLElement>();

  // Each row's key, kept off the JSON: it follows the field object wherever it moves.
  const keys = new WeakMap<object, number>();
  // A lookup for drag and the summary's links, never drawn.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  const byKey = new Map<number, Field>();
  let nextKey = 0;
  function keyOf(f: Field) {
    let k = keys.get(f);
    if (k === undefined) {
      keys.set(f, (k = nextKey++));
      byKey.set(k, f);
    }
    return k;
  }

  /** The field a check's path lands in (`fields.3.fields.1.maxLength`): the deepest one the list
   * draws, so a rich text upload node's field counts as its rich text field. */
  function fieldAt(path: string): Field | undefined {
    let node: unknown = draft?.schema;
    let found: Field | undefined;
    const steps = path.split(".");
    for (const [i, step] of steps.entries()) {
      if (step === "upload" || typeof node !== "object" || node === null) break;
      node = (node as Record<string, unknown>)[step];
      if (steps[i - 1] === "fields" && typeof node === "object" && node !== null) found = node as Field;
    }
    return found;
  }

  // The client checks (D14), on the rows and in the summary.
  const checks = $derived(draft && loaded ? checkSchema(draft.schema, loaded.world).map((e) => ({ ...e, field: fieldAt(e.path) })) : []);
  // The server's, with a rule of its own so they don't hold the button back.
  const shown = $derived([...checks, ...refused.map((e) => ({ ...e, rule: "server" }))]);
  const errors = $derived.by(() => {
    // eslint-disable-next-line svelte/prefer-svelte-reactivity -- rebuilt whole by the $derived
    const out = new Map<Field, string[]>();
    for (const { field, message } of shown) if (field) out.set(field, [...(out.get(field) ?? []), message]);
    return out;
  });
  const rules = $derived.by(() => {
    // eslint-disable-next-line svelte/prefer-svelte-reactivity -- rebuilt whole by the $derived
    const out = new Map<Field, string[]>();
    for (const { field, rule } of checks) if (field) out.set(field, [...(out.get(field) ?? []), rule]);
    return out;
  });
  // A type-level error is under its Settings section, named by it; one about nothing the tabs
  // draw (a block's options) is said as is.
  const REFERRERS: Record<string, string> = { statusReferrers: "versions.drafts", uploadReferrers: "upload" };
  const sectionOfError = (path: string) => {
    const id = draft && sectionOf(path);
    return id && sectionIds(draft.schema).includes(id) ? sectionTitle(id) : undefined;
  };
  const summary = $derived(
    shown.map(({ field, message, path, rule }) => {
      if (field) return { label: nameOf(field), message, target: `row-${keyOf(field)}` };
      const at = path || REFERRERS[rule] || "";
      const section = sectionOfError(at);
      // A server path the builder can't place is listed as written.
      return section ? { label: section, message, target: `setting-${at}` } : { label: rule === "server" ? path : "", message };
    }),
  );
  const renames = $derived(draft?.renames() ?? {});
  const kept = $derived(draft?.kept() ?? new Set<object>());
  // The paths removed saved fields stored values at: a new field there keeps them (D13).
  const removedAt = $derived.by(() => {
    // eslint-disable-next-line svelte/prefer-svelte-reactivity -- rebuilt whole by the $derived
    const out = new Map<string, string>();
    for (const r of draft?.removed ?? []) {
      const id = draft?.identityOf(r.field);
      if (id) out.set(id.originPath, id.originPath.split(".").at(-1)!);
    }
    return out;
  });
  // Where each field's values are stored, in the old names: what a removed field's are under.
  const paths = $derived(draft && removedAt.size ? draft.oldPaths() : new Map<object, string>());
  const none: string[] = [];

  async function focus(f: Field, act: string, or?: string) {
    await tick();
    const row = root?.querySelector(`li[data-row="${keyOf(f)}"]`);
    if (!row) return root?.querySelector<HTMLElement>(`[data-undo="${keyOf(f)}"]`)?.focus();
    // This row's own controls, not those of the rows nested in it.
    const pick = (a?: string) =>
      a ? row.querySelector<HTMLElement>(`:scope > [data-act="${a}"]:not(:disabled), :scope > :not(.kids) [data-act="${a}"]:not(:disabled)`) : null;
    (pick(act) ?? pick(or) ?? pick("toggle"))?.focus();
  }

  async function say(text: string) {
    said = "";
    await tick();
    said = text;
  }

  setBuilder({
    get world() {
      return loaded?.world ?? [];
    },
    get name() {
      return name;
    },
    errorsOf: (f) => errors.get(f) ?? none,
    rulesOf: (f) => rules.get(f) ?? none,
    isKept: (f) => kept.has(f),
    renamedFrom(f) {
      const id = draft?.identityOf(f);
      // renames() counts a field only where it's kept, so one moved away isn't "renamed".
      return id && renames[id.originPath] === f.name ? id.originPath.split(".").at(-1) : undefined;
    },
    usesStored(f) {
      // A stored field's old path is its own, never a removed field's.
      const at = removedAt.size ? paths.get(f) : undefined;
      return at ? removedAt.get(at) : undefined;
    },
    say,
    keyOf,
    fieldOf: (k) => byKey.get(k),
    focus: (f, act, or) => void focus(f, act, or),
    get locked() {
      return locked;
    },
    get drag() {
      return drag;
    },
    set drag(d) {
      drag = d;
    },
    get menu() {
      return menu;
    },
    set menu(f) {
      menu = f;
    },
  });

  // The Editor view tab is only for widths that have it; at others, the list shows.
  $effect(() => {
    if (tab !== "view" || !window.matchMedia) return;
    const mid = window.matchMedia("(960px <= width < 1100px)");
    const leave = () => !mid.matches && void goto(here("fields"), { replace: true, reset: false });
    leave();
    mid.addEventListener("change", leave);
    return () => mid.removeEventListener("change", leave);
  });

  /** "Edit field" in the editor view, or a field's error from the Settings tab: its row, opened
   * and focused, on the Fields tab. */
  async function pick(f: Field) {
    selected = f;
    // Focus stays put through the move, rather than resetting to the page, till the row takes it.
    if (tab !== "fields") await goto(here("fields"), { reset: false });
    void focus(f, "toggle");
  }

  // A type-level error's control on the Settings tab (D17), focused once the tab has drawn it.
  let focusing = $state<string | null>(null);
  async function reveal(target: string) {
    if (target.startsWith("setting-")) {
      focusing = target.slice("setting-".length);
      if (tab !== "settings") await goto(here("settings"), { reset: false });
      return;
    }
    const f = byKey.get(Number(target.replace("row-", "")));
    if (f) void pick(f);
  }

  // Leaving with changes asks first (D3), as an entry's editor does.
  // A new type's draft has nothing stored to differ from, so it counts as changed only once it
  // differs from how it started; once created, as a stored one does.
  let fresh = "";
  const changed = () => !!draft && (draft.baseline ? draft.dirty : canonicalJson(draft.compact()) !== fresh);
  beforeNavigate((nav) => {
    if (!changed() || saving) return;
    // The Fields and Settings tabs are one page.
    if (nav.from && nav.to && nav.from.url.pathname === nav.to.url.pathname) return;
    // Closing or reloading the tab: the browser asks, in its own words.
    if (nav.type === "leave") return nav.cancel();
    if (!confirm(t("builder.leave", { name }))) nav.cancel();
  });

  // The slug as a value: the prop reads the page's params, which every navigation replaces, so
  // switching tabs would otherwise load the draft again and drop its changes.
  const at = $derived(slug);
  // Fresh, not the page-load copy (D3): another Admin may have saved since.
  $effect(() => {
    const slug = at;
    const stop = new AbortController();
    const signal = stop.signal;
    void reloads;
    Promise.all([
      slug ? request<SchemaEntry>("GET", `/api/admin/collections/${encodeURIComponent(slug)}`, { signal }) : null,
      request<{ docs: SchemaEntry[] }>("GET", "/api/admin/collections", { signal }),
    ]).then(
      ([entry, list]) => {
        // A new type waits for its names (D15); nothing of it is fetched, as nothing is stored.
        if (!entry) return void (others = list.docs);
        loaded = { draft: createDraft(entry), world: list.docs, entry };
        // A change running on it (D12): read-only until it ends, then loaded afresh.
        pending = entry.pendingJob;
        if (pending)
          void follow(pending.id, { signal })
            .catch(() => {})
            .then(() => !signal.aborted && reloads++);
      },
      (e) => {
        if (stop.signal.aborted) return;
        if (e instanceof ApiError && e.status === 404) missing = true;
        else failed = errorText(e);
      },
    );
    return () => stop.abort();
  });

  /** The names form's answer: the builder opens on it, on this page, with nothing sent. */
  async function start(schema: Schema) {
    const made = createDraft(null, schema);
    fresh = canonicalJson(made.compact());
    loaded = { draft: made, world: others ?? [], entry: null };
    await tick();
    heading?.focus();
  }
</script>

<!-- A click outside every More menu closes the open one, as the Add new menu does. -->
<svelte:window onclick={(e) => menu && !(e.target instanceof Element && e.target.closest(".more")) && (menu = null)} />

<main>
  {#if missing}
    <h1>{t("errors.notFound")}</h1>
    <p><a href={typesHref()}>{t("nav.contentTypes")}</a></p>
  {:else if failed}
    <h1>{t("nav.contentTypes")}</h1>
    <Banner text={failed.text} requestId={failed.requestId} />
  {:else if !slug && !draft}
    <h1>{t("dashboard.addNew")}</h1>
    {#if NewType && others}<NewType {kind} world={others} onstart={start} />{/if}
  {:else}
    <h1 tabindex="-1" bind:this={heading}>{draft ? t("builder.title", { name }) : t("nav.contentTypes")}</h1>
    {#if draft}
      <div class="bar">
        <nav aria-label={t("types.editFields")}>
          <a href={here("fields")} aria-current={tab === "fields" ? "page" : undefined}>{t("builder.tab.fields")}</a>
          <a href={here("settings")} aria-current={tab === "settings" ? "page" : undefined}>{t("builder.tab.settings")}</a>
          <!-- Only between 960 and 1100 px: wider, the view sits beside the list; narrower, under it. -->
          <a class="mid" href={here("view")} aria-current={tab === "view" ? "page" : undefined}>{t("builder.tab.view")}</a>
        </nav>
        <button
          type="button"
          class="primary"
          bind:this={reviewButton}
          disabled={checks.length > 0 || !draft.dirty || locked}
          aria-describedby={checks.length ? "builder-errors" : undefined}
          onclick={async () => {
            refused = [];
            notice = "";
            ReviewDialog ??= (await import("./ReviewDialog.svelte")).default;
            await tick();
            reviewer?.start();
          }}>{draft.dirty ? t("builder.review") : t("builder.noChanges")}</button
        >
      </div>
      {#if pending}
        <div class="note">
          <Banner tone="info" text={t("builder.running", { name, time: startedAt(pending.runAt) })} />
        </div>
      {:else if notice}
        <div class="note" tabindex="-1" bind:this={noticeEl}><Banner tone="info" text={notice} /></div>
      {/if}
      {#if ReviewDialog && loaded}
        <ReviewDialog
          bind:this={reviewer}
          {draft}
          slug={slug ?? draft.schema.slug}
          world={loaded.world}
          {name}
          onclose={async () => {
            // After a 422 the summary takes focus instead.
            if (refused.length) return;
            await tick();
            // Saved, the banner says so; a disabled button can't hold focus, so the heading does.
            (notice ? noticeEl : reviewButton && !reviewButton.disabled ? reviewButton : heading)?.focus();
          }}
          onerrors={async (errors) => {
            refused = errors.map((e) => ({ ...e, field: fieldAt(e.path) }));
            const first = shown.find((e) => e.rule === "server" && e.field)?.field;
            if (first) selected = first;
            if (tab !== "fields") await goto(here("fields"), { reset: false });
            await tick();
            summaryEl?.focus();
          }}
          onsaved={(text) => (notice = text)}
          onrunning={(on, sends) => {
            running = on;
            saving = on && !!sends;
          }}
          onentry={(entry) => {
            // Created: its own builder from now on, which loads it afresh.
            if (!slug) return void goto(builderHref(entry.schema.slug));
            if (loaded) loaded = { ...loaded, entry, world: loaded.world.map((e) => (e.schema.slug === slug ? entry : e)) };
          }}
        />
      {/if}
      <section
        aria-label={tab === "settings" ? t("builder.tab.settings") : tab === "view" ? t("builder.tab.view") : t("builder.tab.fields")}
        class:split={tab !== "settings"}
        class:viewing={tab === "view"}
        bind:this={root}
      >
        {#snippet errorSummary()}
          {#if summary.length}
            <div id="builder-errors" class="summary"><ErrorSummary items={summary} onreveal={reveal} bind:element={summaryEl} /></div>
          {/if}
        {/snippet}
        {#if loaded}
          <!-- Read-only while a change runs, as the server would refuse another (D18); the rows
               hold their own editing controls, so they still open to be read. -->
          {#if tab === "settings"}
            {@render errorSummary()}
            <fieldset class="lock" disabled={locked}>
              {#if SettingsTab}<SettingsTab {draft} world={loaded.world} focusOn={focusing} onfocused={() => (focusing = null)} />{/if}
            </fieldset>
          {:else}
            <div class="list">
              {@render errorSummary()}
              <FieldList {draft} list={draft.schema.fields} label={name} depth={0} {selected} onselect={(f) => (selected = f)} />
              <fieldset class="lock" disabled={locked}><Removed {draft} /></fieldset>
            </div>
          {/if}
          {#if EditorView}
            <!-- Another draft is another sample: nothing typed for one carries to the next. -->
            {#key loaded.draft}
              <EditorView {draft} world={loaded.world} baseline={loaded.entry} {selected} onselect={pick} hidden={tab === "settings"} />
            {/key}
          {/if}
        {/if}
        <p class="vh" role="status">{said}</p>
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
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: end;
    justify-content: space-between;
    border-bottom: 1px solid var(--c-line);
  }
  .bar .primary {
    margin-bottom: 0.5rem;
  }
  .bar .primary:disabled {
    cursor: not-allowed;
    opacity: 0.55;
  }
  nav {
    display: flex;
  }
  section {
    max-width: 60rem;
    padding-top: 1rem;
  }
  /* The list and the editor view (D5): side by side from 1100 px, the view a tab of its own
     down to 960 px, and stacked below that. */
  section.split {
    max-width: none;
  }
  @media (width < 960px) {
    .split > :global(.view) {
      margin-top: 1.5rem;
    }
  }
  @media (width < 960px), (width >= 1100px) {
    nav a.mid {
      display: none;
    }
  }
  @media (width >= 1100px) {
    section.split {
      display: grid;
      grid-template-columns: 35rem minmax(0, 1fr);
      gap: 1.5rem;
      align-items: start;
    }
    /* Under the top bar, scrolling on its own, so it stays beside whichever row is open. */
    .split > :global(.view) {
      position: sticky;
      top: 4rem;
      max-height: calc(100vh - 5rem);
      overflow-y: auto;
    }
  }
  @media (960px <= width < 1100px) {
    .split:not(.viewing) > :global(.view),
    .split.viewing > .list {
      display: none;
    }
  }
  .summary {
    margin-bottom: 0.5rem;
  }
  .lock {
    display: contents;
  }
  .note {
    margin-top: 1rem;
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
  nav a[aria-current="page"] {
    color: var(--c-text);
    font-weight: 600;
    border-bottom-color: var(--c-accent);
  }
</style>
