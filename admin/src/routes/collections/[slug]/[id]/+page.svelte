<script lang="ts">
  import { setContext, tick, untrack } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { goto } from "$app/navigation";
  import { page } from "$app/state";
  import { request } from "#lib/api/client.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { adminOf, FORM, type FormContext } from "#lib/fields/props.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { createForm, type Form } from "#lib/form/form.svelte.ts";
  import { defaultsToCaller } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { docHref, listHref } from "#lib/nav.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { can, errorText, heldRequest, session, type Field, type Problem, type SchemaEntry } from "#lib/session.svelte.ts";
  import Banner from "#lib/ui/Banner.svelte";

  // The edit and create screens (D15), for now the fields and a plain Save.
  // shortcut: one column of top-level fields, layout kinds and the kinds later steps edit left
  // out (what isn't shown isn't sent); step 11 adds layouts and the summary's links, step 12
  // the publish box, its own create route and the leave guard.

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
  let failures = $state<{ path: string; message: string }[]>([]);
  // What the editors read of the form: whether it's new, the links' titles, the fields.
  const context = $state<FormContext>({ mode: "edit", links: new SvelteMap(), fields: [], invalid: new SvelteMap() });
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
  const shown = (f: Field) => !!f.name && access?.fields?.[f.name]?.read === true && !!editorFor(f);
  const fields = $derived(form ? (schema?.fields ?? []).filter(shown) : []);
  const readOnly = (f: Field) =>
    access?.fields?.[f.name!]?.[action] !== true || !!adminOf(f).readOnly || !!f.virtual || (mode === "edit" && access?.update !== true);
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
    for (const k of Object.keys(form.errors)) delete form.errors[k];
    const found: typeof failures = [];
    for (const f of fields) {
      if (readOnly(f) || filledByServer(f)) continue;
      const name = f.name!;
      // An entry its editor couldn't read left the value as it was, so that isn't checked: the
      // editor shows its own message, which the summary repeats.
      const typed = context.invalid.get(name);
      // A collection with drafts saves to its draft, where `required` waits for publishing:
      // the server's `write_copy` (access.rs) and `mode_for` (documents.rs).
      const why = typed ?? clientCheck(f, form.values[name], { draft: drafts });
      if (!why) continue;
      if (!typed) form.errors[name] = why;
      found.push({ path: name, message: why });
    }
    failures = found;
    // Focusing the summary takes focus from the field, whose leaving shows its own message.
    if (failures.length) return void tick().then(() => summary?.focus());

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
      if (err instanceof ApiError && err.errors.length) {
        for (const x of err.errors) form.errors[x.path] = x.message;
        failures = err.errors;
        await tick();
        summary?.focus();
      }
    } finally {
      saving = false;
    }
  }

  // A path the summary names by its field's label, else as the server wrote it.
  const nameOf = (path: string) => {
    const f = schema?.fields.find((x) => x.name === path);
    return f ? fieldLabel(f) : path;
  };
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
      {#if failures.length}
        <!-- Focused when drawn, so it is read out; a live role as well would read it twice. -->
        <div class="summary" tabindex="-1" bind:this={summary}>
          <h2>{t("form.errorsHeading", { count: failures.length })}</h2>
          <ul>
            {#each failures as f (f.path + f.message)}<li>{nameOf(f.path)}: {f.message}</li>{/each}
          </ul>
        </div>
      {/if}
      <form onsubmit={save} novalidate>
        <!-- Above the fields, so a message a field draws as it's left can't move Save from
             under the pointer between press and release. -->
        <div class="actions">
          <button class="primary" type="submit" disabled={saving || (mode === "edit" && !form.dirty && !context.invalid.size)}>
            {saving ? t("edit.saving") : t("edit.save")}
          </button>
          <p role="status">{status}</p>
        </div>
        {#each fields as f (f.name)}
          {@const Editor = editorFor(f)!}
          {@const name = f.name!}
          <Editor
            field={f}
            path={name}
            bind:value={form.values[name]}
            readOnly={readOnly(f)}
            errors={form.errors[name] ? [form.errors[name]] : []}
            access={{ create: access?.fields?.[name]?.create === true, update: access?.fields?.[name]?.update === true }}
          />
        {/each}
      </form>
    {/if}
  {/if}
</main>

<style>
  main {
    padding: 1.5rem 1rem;
    max-width: 48rem;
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
  .summary {
    margin: 0 0 1.5rem;
    padding: 0.75rem 1rem;
    border: 1px solid var(--c-danger);
    border-left-width: 4px;
    border-radius: 4px;
    background: var(--c-surface);
  }
  .summary h2 {
    margin: 0 0 0.5rem;
    font-size: 1rem;
  }
  .summary ul {
    margin: 0;
    padding-left: 1.25rem;
    overflow-wrap: anywhere;
  }
  .actions {
    margin: 0 0 1.5rem;
    display: flex;
    gap: 1rem;
    align-items: center;
  }
  .actions p {
    margin: 0;
    color: var(--c-ok);
  }
</style>
