<script lang="ts">
  import { setContext, tick, untrack } from "svelte";
  import { SvelteMap, SvelteSet } from "svelte/reactivity";
  import { goto } from "$app/navigation";
  import { page } from "$app/state";
  import { request } from "#lib/api/client.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { failuresOf } from "#lib/fields/invalid.svelte.ts";
  import Fields from "#lib/fields/Fields.svelte";
  import { anyShown, isLayout, prune, splitSidebar, whereConditionsHold } from "#lib/fields/layout.ts";
  import { adminOf, FORM, type FieldState, type FormContext } from "#lib/fields/props.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { conditionHolds } from "#lib/form/conditions.ts";
  import { mapErrors, place, type SummaryItem } from "#lib/form/errors.ts";
  import { createForm, type Form } from "#lib/form/form.svelte.ts";
  import { defaultsToCaller } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { docHref, listHref } from "#lib/nav.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { can, errorText, heldRequest, session, type Field, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";
  import ErrorSummary from "#lib/ui/ErrorSummary.svelte";
  import LiveRegion from "#lib/ui/LiveRegion.svelte";

  // The edit and create screens (D15), for now the fields and a plain Save.
  // shortcut: the kinds later steps edit are left out (what isn't shown isn't sent); step 12
  // adds the publish box, its own create route and the leave guard.

  type Obj = Record<string, unknown>;
  type Answers = { read?: boolean; create?: boolean; update?: boolean };
  type DocAccess = { update?: boolean; fields?: Record<string, Answers> };

  const slug = $derived(page.params.slug ?? "");
  const id = $derived(page.params.id ?? "");
  const mode = $derived<"create" | "edit">(id === "new" ? "create" : "edit");
  // Hidden collections still open by address; globals, blocks and unknown slugs don't.
  const entry = $derived(
    session.schemas.find(
      (e) => e.schema.slug === slug && (e.schema.kind ?? "collection") === "collection" && can(slug, mode === "create" ? "create" : "read"),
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
  let status = $state("");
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
    const start = (doc: Obj | null, a: DocAccess) => {
      access = a;
      form = createForm(e, doc, m, a.fields);
      Object.assign(context, { mode: m, links: form.links, fields: e.schema.fields });
    };
    // shortcut: field access comes from `/api/access`, so a conditional update shows as allowed
    // until a save is refused; step 12 reads the document's own answer (S5) once this stack
    // carries that route.
    const a: DocAccess = { update: can(s, "update"), fields: session.access?.collections[s]?.fields };
    if (m === "create") {
      start(null, a);
      return;
    }
    const ctl = new AbortController();
    request<Obj>("GET", `/api/${s}/${encodeURIComponent(i)}`, { query: { depth: 1, draft: draft || undefined }, signal: ctl.signal })
      .then((doc) => start(doc, a))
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
  // The right column only while one of its fields shows.
  const side = $derived(!!form && anyShown(columns.sidebar, form.values));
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
    mode === "create" ? t("edit.addNew", { label: inline }) : schema && form ? titleOf(schema, { ...form.baseline, id }) : label.singular,
  );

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
    const sent = form.beginSave();
    const body = form.patch();
    const path = `/api/${slug}/${encodeURIComponent(id)}`;
    try {
      if (mode === "create") {
        const doc = await heldRequest<{ id: string }>("POST", `/api/${slug}`, { json: body });
        // The edit screen reads it back, as saved.
        await goto(docHref(slug, doc.id), { replaceState: true });
        return;
      }
      // Without a known `updatedAt` no precondition can be right, so none is sent.
      const headers: Record<string, string> = form.updatedAt ? { "tachyon-if-updated-at": form.updatedAt } : {};
      const answer = await heldRequest<Obj>("PATCH", path, { json: body, headers });
      await form.markSaved(answer, sent, () => request<Obj>("GET", path, { query: { depth: 1, draft: drafts || undefined } }));
      status = t("edit.saved");
    } catch (err) {
      problem = errorText(err);
      if (err instanceof ApiError && err.errors.length) await showErrors(err.errors);
    } finally {
      saving = false;
    }
  }
</script>

<svelte:head>
  <title>{schema ? heading || label.singular : t("errors.notFound")} · {t("app.title")}</title>
</svelte:head>

<main>
  {#if !schema}
    <h1>{t("errors.notFound")}</h1>
  {:else}
    <p class="crumb">
      <a href={listHref(slug)}>{label.plural}</a>
      <span aria-hidden="true">›</span>
      {mode === "create" ? t("edit.addNew", { label: inline }) : t("edit.heading", { label: inline })}
    </p>
    <h1>{heading}</h1>
    {#if loadError}<Banner text={loadError.text} requestId={loadError.requestId} />{/if}
    {#if form}
      {#if problem && !failures.length}<Banner text={problem.text} requestId={problem.requestId} />{/if}
      {#if failures.length}<ErrorSummary items={failures} onreveal={reveal} bind:element={summary} />{/if}
      <form onsubmit={save} novalidate>
        <!-- Above the fields, so a message a field draws as it's left can't move Save from
             under the pointer between press and release. -->
        <div class="actions">
          <button class="primary" type="submit" disabled={saving || (mode === "edit" && !form.dirty && !context.invalid.size)}>
            {saving ? t("edit.saving") : t("edit.save")}
          </button>
          <LiveRegion text={status} />
        </div>
        <div class="columns" class:split={side}>
          <div><Fields fields={columns.main} path="" bind:value={form.values} /></div>
          {#if side}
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
            </div>
          {/if}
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
  .split {
    display: grid;
    grid-template-columns: minmax(0, 48rem) minmax(14rem, 18rem);
    gap: 1.5rem;
    align-items: start;
  }
  .columns:not(.split) {
    max-width: 48rem;
  }
  .box {
    margin: 0 0 1rem;
    padding: 0.75rem 1rem 0;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  @media (width < 900px) {
    .split {
      grid-template-columns: minmax(0, 1fr);
    }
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
  .actions {
    margin: 0 0 1.5rem;
    display: flex;
    gap: 1rem;
    align-items: center;
  }
</style>
