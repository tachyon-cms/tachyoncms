<script lang="ts">
  import { setContext, tick, untrack } from "svelte";
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import { beforeNavigate, goto } from "$app/navigation";
  import { page } from "$app/state";
  import { ApiError } from "#lib/api/errors.ts";
  import PublishBox from "#lib/edit/PublishBox.svelte";
  import Permalink from "#lib/edit/Permalink.svelte";
  import { type DocAccess, loadDocument, redirecting, save as saveForm, type Unsaved } from "#lib/edit/save.ts";
  import { failuresOf } from "#lib/fields/invalid.svelte.ts";
  import Fields from "#lib/fields/Fields.svelte";
  import { isLayout, prune, splitSidebar, whereConditionsHold } from "#lib/fields/layout.ts";
  import { adminOf, FORM, type FieldState, type FormContext } from "#lib/fields/props.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { conditionHolds } from "#lib/form/conditions.ts";
  import { mapErrors, place, type SummaryItem } from "#lib/form/errors.ts";
  import { createForm, type Form } from "#lib/form/form.svelte.ts";
  import { defaultsToCaller } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { listHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { titleField, titleOf } from "#lib/schema/title.ts";
  import { can, errorText, heldRequest, session, type Field, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";

  // The edit and create screens (D15): the fields, and the publish box beside them.
  // shortcut: the kinds later steps edit are left out (what isn't shown isn't sent).

  type Obj = Record<string, unknown>;

  // A global is edited as a stored document is: no create, no trash; its first save makes it.
  let { mode, global = false }: { mode: "create" | "edit"; global?: boolean } = $props();
  const slug = $derived(page.params.slug ?? "");
  const id = $derived(mode === "edit" ? (page.params.id ?? "") : "");
  // Hidden collections still open by address; globals, blocks and unknown slugs don't.
  const entry = $derived(
    session.schemas.find(
      (e) =>
        e.schema.slug === slug &&
        (e.schema.kind ?? "collection") === (global ? "global" : "collection") &&
        can(slug, mode === "create" ? "create" : "read"),
    ),
  );
  const schema = $derived(entry?.schema);
  const label = $derived(schema ? labelOf(schema) : { singular: "", plural: "" });
  // In a sentence: "Edit article", but "Edit FAQ".
  const inline = $derived(/^.[a-z]/.test(label.singular) ? label.singular.charAt(0).toLowerCase() + label.singular.slice(1) : label.singular);
  const drafts = $derived(!!schema?.versions?.drafts);

  let form = $state.raw<Form>();
  let access = $state.raw<DocAccess>();
  let loadError = $state<Problem>();
  let problem = $state<Problem>();
  let saving = $state(false);
  // Set on the way out after a trash, which the leave guard has no reason to stop.
  let leaving = false;
  let status = $state("");
  let formEl = $state<HTMLFormElement>();
  let title = $state<HTMLElement>();
  let summary = $state<HTMLElement>();
  let failures = $state.raw<SummaryItem[]>([]);
  // Messages by the data path of the field showing them, until it's edited.
  const fieldErrors = new SvelteMap<string, string[]>();
  // What the editors read of the form: whether it's new, the links' titles, the fields.
  const context = $state<FormContext>({ mode: "edit", links: new SvelteMap(), fields: [], invalid: new SvelteMap(), open: new SvelteSet() });
  setContext(FORM, context);

  $effect(() => {
    const [s, i, e, m, draft] = [slug, id, entry, mode, drafts && can(slug, "readDrafts")];
    // Only those: what loading reads and writes (the form's own state) mustn't run it again.
    // `session.access` is read untracked too: it changes only on a reload (ruling 7.2).
    return untrack(() => load(s, i, e, m, draft));
  });

  function load(s: string, i: string, e: SchemaEntry | undefined, m: "create" | "edit", draft: boolean) {
    form = access = loadError = problem = undefined;
    status = "";
    failures = [];
    fieldErrors.clear();
    if (!e) return;
    // What the create screen handed over, taken off the history entry at once, so leaving
    // before the load ends can't have Back replay it.
    const created = m === "edit" && !!page.state.created;
    const left = created ? page.state.unsaved : undefined;
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    if (created) void goto(page.url.href, { shallow: true, replace: true, state: {} });
    const start = (doc: Obj | null, a: DocAccess) => {
      access = a;
      // Typing the create screen couldn't store: put back over what was loaded, on the
      // `updatedAt` it was sent with.
      form = createForm(e, left && doc ? { ...doc, updatedAt: left.updatedAt } : doc, m, a.fields);
      if (left) {
        form.values = structuredClone(left.values);
        // Nothing differs from what's stored: the save landed after all (its answer was
        // lost), so the stored `updatedAt` is the one to go on.
        if (!form.dirty) form = createForm(e, doc, m, a.fields);
      }
      Object.assign(context, { mode: m, links: form.links, fields: e.schema.fields });
      if (created) void arrived(left);
    };
    if (m === "create") {
      // Nothing is stored yet for a document's own answer to judge.
      start(null, { fields: session.access?.collections[s]?.fields });
      return;
    }
    const ctl = new AbortController();
    loadDocument(s, i, { draft, signal: ctl.signal, global })
      .then(({ doc, access: a }) => start(doc, a))
      .catch((err: unknown) => {
        if (!(err instanceof DOMException && err.name === "AbortError")) loadError = errorText(err);
      });
    return () => ctl.abort();
  }

  const action = $derived(mode === "create" ? "create" : "update");
  // Access answers are by data path, so a field in a row or tab is looked up where its value sits.
  const shown = (f: Field, path: string) => !!editorFor(f) && (isLayout(f) || (!!f.name && access?.fields?.[path]?.read === true));
  const fields = $derived(form ? prune(schema?.fields ?? [], shown) : []);
  const columns = $derived(splitSidebar(fields));
  const readOnly = (f: Field, path: string) =>
    access?.fields?.[path]?.[action] !== true || !!adminOf(f).readOnly || !!f.virtual || (mode === "edit" && access?.update !== true);
  const fieldState = (f: Field, path: string): FieldState => ({
    readOnly: readOnly(f, path),
    errors: fieldErrors.get(path) ?? [],
    access: { create: access?.fields?.[path]?.create === true, update: access?.fields?.[path]?.update === true },
  });
  context.fieldState = fieldState;
  context.doc = () => form?.values ?? {};
  context.errorPaths = () => [...fieldErrors.keys(), ...context.invalid.keys()];
  context.edited = (path) => {
    for (const k of fieldErrors.keys()) if (k === path || k.startsWith(`${path}.`)) fieldErrors.delete(k);
  };

  /** Just made on the create screen, which this one replaced. Says so and starts focus here,
   * rather than on the page itself; or shows why what was typed meanwhile wasn't saved. */
  async function arrived(left: Unsaved) {
    if (left) {
      await refused(new ApiError(left.error));
      // The summary took focus when there is one.
      if (!failures.length) title?.focus();
      return;
    }
    status = t("edit.saved");
    await tick();
    title?.focus();
  }

  /** A save the server refused or never answered: what it said, and each field it named. */
  async function refused(err: unknown) {
    problem = err instanceof ApiError && err.status === 0 ? { text: t("save.failed") } : errorText(err);
    await tick();
    if (err instanceof ApiError && err.errors.length) await showErrors(err.errors);
  }

  /** Shows `errors` on the form (D13): each on its field, what holds it opened, all listed in the
   * summary, which takes focus. Entries an editor couldn't read are its own to show. */
  async function showErrors(errors: { path: string; message: string }[]) {
    const mapped = mapErrors(errors, fields, { doc: form?.values ?? {}, schema: schema?.fields ?? [] });
    for (const [p, messages] of mapped.byPath) if (!context.invalid.has(p)) fieldErrors.set(p, messages);
    openAll(mapped.open);
    failures = mapped.summary;
    await tick();
    summary?.focus();
  }

  /** Opens each container, even one asked for before and closed since. */
  function openAll(containers: Iterable<unknown>) {
    context.open?.clear();
    for (const c of containers) context.open?.add(c);
  }

  /** A summary link: opens what holds the field, then focuses its first control (a control
   * inside something closed can't take focus). */
  async function reveal(target: string) {
    openAll(place(fields, target, { doc: form?.values ?? {} })?.containers ?? []);
    await tick();
    const holder = document.querySelector(`[data-path="${CSS.escape(target)}"]`);
    holder?.querySelector<HTMLElement>("input, select, textarea, button, [tabindex]")?.focus();
  }
  const at = (obj: unknown, path: string) => path.split(".").reduce<unknown>((v, k) => (v as Obj | undefined)?.[k], obj);
  // Neither a `$user.id` field nor a slug made from another field holds anything until the
  // server fills it on create.
  const filledByServer = (f: Field) => mode === "create" && (defaultsToCaller(f) || (f.type === "slug" && !!f.from));
  const heading = $derived(
    mode === "create"
      ? t("edit.addNew", { label: inline })
      : schema && form && !global
        ? titleOf(schema, { ...form.baseline, id })
        : label.singular,
  );
  // The permalink line sits under the title field, or above the fields when that's in a
  // layout; a global has no address of its own.
  const url = $derived(!global && typeof schema?.url === "string" ? schema.url : null);
  const titleAt = $derived(schema ? columns.main.findIndex((f) => f.name === titleField(schema)) + 1 : 0);
  const slugName = $derived(schema ? dataFields(schema.fields).find((f) => f.type === "slug")?.name : undefined);
  // What the footer names; a global's id is its collection's.
  const docId = $derived(global ? (typeof form?.baseline.id === "string" ? form.baseline.id : "") : mode === "edit" ? id : "");
  const apiUrl = $derived(
    mode === "create" || schema?.admin?.hideAPIURL ? null : global ? `/api/globals/${encodeURIComponent(slug)}?draft=true` : `/api/${slug}/${encodeURIComponent(id)}?draft=true`,
  );
  let copied = $state("");
  async function copyId() {
    copied = "";
    await navigator.clipboard.writeText(docId);
    copied = t("footer.copied");
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!form || !schema || saving) return;
    status = "";
    problem = undefined;
    fieldErrors.clear();
    // An entry an editor couldn't read, at any depth, left the value as it was, so its field
    // isn't checked: the editor shows its own message, which the summary repeats.
    // A collection with drafts saves to its draft, where `required` waits for publishing:
    // the server's `write_copy` (access.rs) and `mode_for` (documents.rs).
    // A field a condition hides can't be fixed, so it isn't checked (D13).
    const found = failuresOf(whereConditionsHold(fields, form.values), context.invalid, (f, path) => {
      if (readOnly(f, path) || filledByServer(f)) return;
      return clientCheck(f, at(form!.values, path), { draft: drafts });
    });
    // Focusing the summary takes focus from the field, whose leaving shows its own message.
    failures = [];
    if (found.length) return void showErrors(found);

    saving = true;
    try {
      await saveForm(form, { slug, id: mode === "edit" ? id : undefined, draft: drafts, global });
      if (mode === "edit") status = t("edit.saved");
    } catch (err) {
      await refused(err);
    } finally {
      saving = false;
    }
  }

  /** Move to Trash (D15): no confirm, as WordPress; the list says so and offers Undo. */
  async function trash() {
    if (!form || !schema || saving) return;
    saving = true;
    problem = undefined;
    try {
      await heldRequest("DELETE", `/api/${slug}/${encodeURIComponent(id)}`);
      leaving = true;
      await goto(listHref(slug), { state: { trashed: { slug, id, title: heading } } });
    } catch (err) {
      problem = errorText(err);
    } finally {
      saving = false;
    }
  }

  const editable = $derived(!!form && (mode === "create" || access?.update === true));
  // An entry an editor couldn't read counts as a change: saving is how it gets named.
  const blocked = $derived(saving || (mode === "edit" && !form?.dirty && !context.invalid.size));

  beforeNavigate((nav) => {
    // A tab another account took over can't save anything, so there's nothing to keep.
    // Text an editor can't read counts as a change too, as it does for Save.
    if (leaving || !(form?.dirty || context.invalid.size) || session.switched) return;
    // Create moving to the document it made, which gets what was typed on the way.
    if (nav.to && nav.to.url.pathname === redirecting()) return;
    // Closing or reloading the tab: the browser asks, in its own words.
    if (nav.type === "leave") nav.cancel();
    else if (!confirm(t("edit.leave"))) nav.cancel();
  });

  function onkeydown(e: KeyboardEvent) {
    if (e.key.toLowerCase() !== "s" || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    // Not the browser's Save Page, even when there's nothing to save.
    e.preventDefault();
    if (editable && !blocked) formEl?.requestSubmit();
  }
</script>

<svelte:window {onkeydown} />

<svelte:head>
  <title>{schema ? heading || label.singular : t("errors.notFound")} · {t("app.title")}</title>
</svelte:head>

<main>
  {#if !schema}
    <h1>{t("errors.notFound")}</h1>
  {:else}
    {#if !global}
      <p class="crumb">
        <a href={listHref(slug)}>{label.plural}</a>
        <span aria-hidden="true">›</span>
        {mode === "create" ? t("edit.addNew", { label: inline }) : t("edit.heading", { label: inline })}
      </p>
    {/if}
    <h1 tabindex="-1" bind:this={title}>{heading}</h1>
    {#if loadError}<Banner text={loadError.text} requestId={loadError.requestId} />{/if}
    {#if form}
      {#if failures.length}<ErrorSummary items={failures} onreveal={reveal} bind:element={summary} />{/if}
      <form onsubmit={save} novalidate bind:this={formEl}>
        <div class="columns">
          <div>
            {#if url}
              <Fields fields={columns.main.slice(0, titleAt)} path="" bind:value={form.values} />
              <Permalink
                fields={schema.fields}
                {url}
                values={form.values}
                onedit={slugName && dataFields(fields).some((f) => f.name === slugName) ? () => reveal(slugName) : undefined}
              />
              <Fields fields={columns.main.slice(titleAt)} path="" bind:value={form.values} />
            {:else}
              <Fields fields={columns.main} path="" bind:value={form.values} />
            {/if}
          </div>
          <!-- After the fields, and the publish box after the sidebar fields, so Tab reaches Save
               last; shown on top. Sticky, so Save stays in reach on a long form, and a message
               a field draws can't move it. -->
          <div class="side">
            {#each columns.sidebar as f, i (i)}
              <!-- A box per field; the editor's own label, legend or button titles it. Hidden
                   in place, as Fields hides one, so a hidden field leaves no empty box. -->
              {#if conditionHolds(f, [], form.values)}
                <section class="box">
                  <Fields fields={[f]} path="" bind:value={form.values} />
                </section>
              {/if}
            {/each}
            <PublishBox
              {mode}
              label={inline}
              readOnly={!editable}
              {saving}
              disabled={blocked}
              {status}
              updatedAt={form.updatedAt}
              problem={failures.length ? undefined : problem}
              mayTrash={!global && access?.delete === true}
              ontrash={trash}
            />
            {#if docId || apiUrl}
              <p class="footer">
                {#if docId}
                  <span class="id">{t("footer.id")} <span class="mono">{docId}</span></span>
                  <button type="button" aria-label={t("footer.copyLabel")} onclick={copyId}>{t("footer.copy")}</button>
                  <LiveRegion text={copied} />
                {/if}
                {#if apiUrl}
                  <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- the API, not an admin route -->
                  <a href={apiUrl} target="_blank" rel="noopener noreferrer">{t("footer.api")}</a>
                {/if}
              </p>
            {/if}
          </div>
        </div>
      </form>
    {/if}
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
    max-width: 72rem;
  }
  .columns {
    display: grid;
    grid-template-columns: minmax(0, 48rem) 20rem;
    gap: 1.5rem;
    align-items: start;
  }
  /* Under the top bar; a tall sidebar scrolls inside, so nothing passes under the box. */
  .side {
    position: sticky;
    top: 4rem;
    max-height: calc(100vh - 5rem);
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 1rem;
  }
  .side > :global(.box) {
    margin: 0;
  }
  .side > :global(.publish) {
    order: -1;
  }
  .box {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem 0;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  @media (width < 960px) {
    .columns {
      grid-template-columns: minmax(0, 1fr);
    }
    /* Only the publish box goes on top, where a sticky one would cover the form; the sidebar
       fields follow the main ones. */
    .side {
      display: contents;
    }
  }
  .footer {
    margin: 0;
    padding: 0 0.25rem;
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.75rem;
    align-items: center;
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  .footer button {
    min-height: 1.5rem;
    padding: 0 0.5rem;
    font-size: 0.875rem;
  }
  /* The id on a line of its own, whole where the column allows; Copy and the link under it. */
  .id {
    flex-basis: 100%;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: 0.8125rem;
    overflow-wrap: anywhere;
  }
  .crumb {
    margin: 0 0 0.25rem;
    color: var(--c-muted);
  }
  h1 {
    margin: 0 0 1.5rem;
    font-size: 1.5rem;
    overflow-wrap: anywhere;
  }
</style>
