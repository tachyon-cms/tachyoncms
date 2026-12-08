<script lang="ts">
  import { getAllContexts, untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import type { Editor } from "#lib/richtext/editor.ts";
  import { canonical, disallowed, normalise, plainText, refusedHrefs, type StoredDoc, untrailed } from "#lib/richtext/normalise.ts";
  import BlockView from "#lib/richtext/nodes/BlockView.svelte";
  import RelationshipView from "#lib/richtext/nodes/RelationshipView.svelte";
  import UploadView from "#lib/richtext/nodes/UploadView.svelte";
  import { svelteView } from "#lib/richtext/nodes/view.svelte.ts";
  import Toolbar from "#lib/richtext/Toolbar.svelte";
  import { checkFile, refusal, sendFile, uploadOf } from "#lib/media/upload.ts";
  import { labelOf } from "#lib/schema/labels.ts";
  import { can } from "#lib/session.svelte.ts";
  import { schemaOf } from "./relationship.ts";
  import Field from "./Field.svelte";
  import { reportInvalid } from "./invalid.svelte.ts";
  import { formContext, type FieldProps } from "./props.ts";

  // The dirty rule (D17): `value` stays the stored JSON, byte for byte, until the user changes
  // the document; only then does it become the editor's canonical output. So opening, at any
  // depth, never makes the form dirty, and a value the editor can't hold is never sent.
  let { field, path, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const form = formContext();

  let editor = $state.raw<Editor>();
  let phase = $state<"loading" | "ready" | "broken" | "failed">("loading");
  let notice = $state("");
  // The canonical form of what the editor holds, to tell a new value from outside.
  let holds = "";
  const key = (v: unknown) => canonicalJson(typeof v === "object" && v !== null ? canonical(v as StoredDoc) : v);
  // The value as last loaded, and its canonical form as the editor's output would read: an
  // edit that comes back to it (an undo) gives back these very bytes, so the field is clean.
  let loaded: unknown;
  let loadedKey = "";
  const remember = (v: unknown) => {
    loaded = v;
    loadedKey = typeof v === "object" && v !== null ? canonicalJson(canonical(untrailed(v as StoredDoc))) : "";
  };

  const label: Record<string, () => string> = {
    bold: () => t("richtext.feature.bold"),
    italic: () => t("richtext.feature.italic"),
    underline: () => t("richtext.feature.underline"),
    strike: () => t("richtext.feature.strike"),
    subscript: () => t("richtext.feature.subscript"),
    superscript: () => t("richtext.feature.superscript"),
    code: () => t("richtext.feature.code"),
    link: () => t("richtext.feature.link"),
    heading: () => t("richtext.feature.heading"),
    bulletList: () => t("richtext.feature.bulletList"),
    orderedList: () => t("richtext.feature.orderedList"),
    taskList: () => t("richtext.feature.taskList"),
    blockquote: () => t("richtext.feature.blockquote"),
    horizontalRule: () => t("richtext.feature.horizontalRule"),
    hardBreak: () => t("richtext.feature.hardBreak"),
    table: () => t("richtext.feature.table"),
    codeBlock: () => t("richtext.feature.codeBlock"),
    relationship: () => t("richtext.feature.relationship"),
    block: () => t("richtext.feature.block"),
    upload: () => t("richtext.feature.upload"),
  };
  const features = $derived(Array.isArray(field.features) ? (field.features as string[]) : undefined);
  const allowed = (f: string) => !features || features.includes(f);
  const list = new Intl.ListFormat("en", { type: "conjunction" });

  // What a normalise throw said of the last edit; while set, the form refuses to save.
  let unsaveable = $state("");
  reportInvalid(() => path, () => (unsaveable ? t("richtext.unsaveableShort", { detail: unsaveable }) : ""));

  function aria(a: Record<string, string | undefined>, id: string): Record<string, string> {
    const described = [a["aria-describedby"], notice && `${id}-notice`, unsaveable && `${id}-unsaveable`].filter(Boolean).join(" ");
    // aria-label, not aria-labelledby: with a label to follow, axe crashes Firefox's page once a
    // field has been typed in (seen with the <label> and with a span inside it).
    const out: Record<string, string> = { "aria-label": fieldLabel(field) };
    if (field.required) out["aria-required"] = "true";
    if (described) out["aria-describedby"] = described;
    if (a["aria-invalid"] || unsaveable) out["aria-invalid"] = "true";
    if (readOnly) out["aria-readonly"] = "true";
    return out;
  }
  // What the editable element says about itself, kept up to date by the frame below.
  let attrs = $state.raw<Record<string, string>>({});

  /** The value can't be held whole: show it read-only, and never send it. */
  function broken() {
    phase = "broken";
    editor?.destroy();
    editor = undefined;
  }

  let load: ((e: Editor, value: unknown) => void) | undefined;
  let arm: ((e: Editor) => void) | undefined;

  // Node views draw with the form's own context: its links, errors and lists.
  const context = getAllContexts();
  const base = () => ({ field, base: path, readOnly, context, arm: (e: Editor) => arm?.(e) });
  const views = {
    relationship: svelteView(RelationshipView, base),
    upload: svelteView(UploadView, base),
    block: svelteView(BlockView, base),
  };

  // What happened to the last files pasted or dropped, read out as it changes.
  let said = $state("");

  /** Pasted or dropped images go to the field's first upload collection (D17); the editor
   * takes no other files. */
  function onFiles(files: File[], at: number): boolean {
    const images = files.filter((f) => f.type.startsWith("image/"));
    if (!images.length) return false;
    const slug = Object.keys((field.upload as { collections?: Record<string, unknown> } | undefined)?.collections ?? {})[0];
    const schema = slug ? schemaOf(slug, form.schemas) : undefined;
    const into = schema ? labelOf(schema).plural : "";
    for (const file of images) {
      const name = file.name || "image";
      if (!allowed("upload") || !schema) {
        said = t("richtext.paste.noFiles", { name, label: fieldLabel(field) });
        continue;
      }
      if (!can(slug, "create")) {
        said = t("richtext.paste.cantCreate", { name, label: into });
        continue;
      }
      const refused = checkFile(file, uploadOf(schema) ?? {});
      if (refused) {
        said = refused;
        continue;
      }
      said = t("richtext.paste.uploading", { name, label: into });
      // Where it was pasted, moved along by every edit made while it uploads.
      let pos = at;
      const e0 = editor;
      const follow = ({ transaction }: { transaction: { mapping: { map: (p: number) => number } } }) => (pos = transaction.mapping.map(pos));
      e0?.on("transaction", follow);
      sendFile(slug, file, {}, { onProgress: () => {} }).then(
        (doc) => {
          e0?.off("transaction", follow);
          const e = editor;
          if (!e || e !== e0 || typeof doc.id !== "string") return;
          const title = typeof doc.filename === "string" ? doc.filename : doc.id;
          form.links.set(`${slug}:${doc.id}`, typeof doc.thumbnailURL === "string" ? { title, thumbnail: doc.thumbnailURL } : { title });
          e.chain()
            .insertContentAt(Math.min(pos, e.state.doc.content.size), { type: "upload", attrs: { relationTo: slug, value: doc.id } })
            .run();
          said = t("richtext.paste.uploaded", { name, label: into });
        },
        (err: unknown) => {
          e0?.off("transaction", follow);
          said = t("richtext.paste.failed", { name, reason: refusal(err) });
        },
      );
    }
    return true;
  }

  /** Makes the editor in `host`, as editable as the field is now; a field that turns read-only
   * or back gets a new one, since links render differently in each. */
  function mount(host: HTMLElement) {
    let gone = false;
    let mine: Editor | undefined;
    untrack(() => {
      // A new editor holds the stored value: nothing unsaved is left of the last one.
      unsaveable = "";
      (async () => {
        const kit = await import("#lib/richtext/editor.ts");
        if (gone) return;
        load = kit.load;
        arm = kit.arm;
        const stored = value;
        holds = key(stored);
        remember(stored);
        const e = await kit.createEditor(host, {
          value: stored,
          features,
          editable: !readOnly,
          attributes: attrs,
          onUserChange: (json) => {
            let next: StoredDoc;
            try {
              next = canonical(normalise(json, form.schemas, field, form.links));
            } catch (err) {
              // The value stays the last good one, and the form can't be saved or left quietly.
              unsaveable = err instanceof Error ? err.message : String(err);
              return;
            }
            unsaveable = "";
            const back = canonicalJson(next) === loadedKey;
            // As `key` reads it, so the stored bytes given back aren't taken for a load from outside.
            holds = back ? key(loaded) : canonicalJson(next);
            value = back ? loaded : next;
            form.edited?.(path);
          },
          onContentError: () => (phase = "broken"),
          views,
          onFiles,
        });
        mine = e;
        if (gone || phase === "broken") return e.destroy();
        editor = e;
        phase = "ready";
        // Filled after the live region is on the page, so it's announced.
        const names = disallowed(stored, features);
        const hrefs = refusedHrefs(stored);
        notice = [
          names.length ? t("richtext.disallowed", { features: list.format(names.map((n) => label[n]())) }) : "",
          hrefs.length ? t("richtext.badLinks", { links: list.format(hrefs) }) : "",
        ]
          .filter(Boolean)
          .join(" ");
      })().catch(() => !gone && phase !== "broken" && (phase = "failed"));
    });
    return () => {
      gone = true;
      mine?.destroy();
      if (editor === mine) editor = undefined;
    };
  }

  /** The field's label focuses the editor, as a label does its control. */
  function labelFocus(id: string) {
    const el = document.querySelector(`label[for="${id}"]`);
    const focus = () => editor?.commands.focus();
    el?.addEventListener("click", focus);
    return () => el?.removeEventListener("click", focus);
  }

  $effect(() => {
    const e = editor;
    if (e) e.setOptions({ editorProps: { ...e.options.editorProps, attributes: { "aria-multiline": "true", ...attrs } } });
  });

  // A new value from outside (a save's answer, a reload) replaces the document, as a load.
  $effect(() => {
    const k = key(value);
    const e = editor;
    if (!e || !load || k === holds) return;
    holds = k;
    remember(untrack(() => value));
    // What the editor held is gone, and with it what couldn't be saved of it.
    unsaveable = "";
    try {
      load(e, untrack(() => value));
    } catch {
      broken();
    }
  });
</script>

<Field {field} {errors} {readOnly} {compact}>
  {#snippet children(a)}
    <div class={["rich", editor && !readOnly && "tools"]} {@attach () => labelFocus(a.id)}>
      {#if phase === "broken"}
        <p class="notice" id="{a.id}-broken">{t("richtext.cantEdit")}</p>
        <div class="fallback" role="region" aria-label={fieldLabel(field)} aria-describedby="{a.id}-broken">{plainText(value)}</div>
      {:else}
        <p class={["notice", !notice && "vh"]} id="{a.id}-notice" role="status">{notice}</p>
        {#if phase === "loading"}<p class="hint">{t("richtext.loading")}</p>{/if}
        {#if phase === "failed"}<p class="field-error">{t("richtext.loadFailed")}</p>{/if}
        {#if editor && !readOnly}
          {@const e = editor}
          <Toolbar editor={e} {field} {path} label={fieldLabel(field)} {allowed} onarm={() => arm?.(e)} />
        {/if}
        {#key readOnly}
          <div class="editor" class:ro={readOnly} {@attach mount} {@attach () => void (attrs = aria(a, a.id))}></div>
        {/key}
        {#if unsaveable}<p class="field-error" id="{a.id}-unsaveable">{t("richtext.unsaveable", { detail: unsaveable })}</p>{/if}
        <p class="said" role="status">{said}</p>
      {/if}
    </div>
  {/snippet}
</Field>

<style>
  .rich {
    width: 100%;
    min-width: 0;
  }
  .notice {
    margin: 0 0 0.5rem;
    padding: 0.5rem 0.75rem;
    border: 1px solid var(--c-warn);
    border-left-width: 4px;
    border-radius: 4px;
    background: var(--c-surface);
  }
  /* Empty, it stays in the accessibility tree, so what's put in it later is announced. */
  .notice:global(.vh) {
    margin: 0;
    border: 0;
    padding: 0;
  }
  .editor :global(.ProseMirror) {
    box-sizing: border-box;
    min-height: 8rem;
    padding: 0.5rem 0.75rem;
    border: 1px solid var(--c-border);
    border-radius: 4px;
    background: var(--c-surface);
    line-height: 1.6;
    overflow-wrap: anywhere;
  }
  .tools .editor :global(.ProseMirror) {
    border-top: 0;
    border-radius: 0 0 4px 4px;
  }
  .said {
    margin: 0.375rem 0 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .said:empty {
    margin: 0;
  }
  .editor :global(.ProseMirror:focus) {
    border-color: var(--c-focus);
  }
  .editor :global(.ProseMirror[aria-invalid="true"]) {
    border-color: var(--c-danger);
  }
  .editor.ro :global(.ProseMirror),
  .fallback {
    background: var(--c-bg);
  }
  .fallback {
    box-sizing: border-box;
    padding: 0.5rem 0.75rem;
    border: 1px solid var(--c-line);
    border-radius: 4px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .editor :global(.ProseMirror > :first-child) {
    margin-top: 0;
  }
  .editor :global(.ProseMirror > :last-child) {
    margin-bottom: 0;
  }
  .editor :global(:is(p, ul, ol, blockquote, pre, table)) {
    margin: 0 0 0.75rem;
  }
  .editor :global(:is(h1, h2, h3, h4, h5, h6)) {
    margin: 1rem 0 0.5rem;
    line-height: 1.3;
  }
  .editor :global(blockquote) {
    padding-left: 0.75rem;
    border-left: 3px solid var(--c-line);
    color: var(--c-muted);
  }
  .editor :global(:is(code, pre)) {
    font-family: var(--font-mono);
    font-size: 0.875em;
    background: var(--c-bg);
    border-radius: 3px;
  }
  .editor :global(code) {
    padding: 0.1em 0.3em;
  }
  .editor :global(pre) {
    padding: 0.5rem 0.75rem;
    overflow-x: auto;
  }
  .editor :global(pre code) {
    padding: 0;
    background: none;
  }
  .editor :global(a) {
    color: var(--c-accent);
  }
  /* A link's box as tall as the line (24 px): inside the editor, itself a target, axe holds it
   * to WCAG 2.5.8 even alone on a line. The padding moves nothing around it. */
  .editor :global(.ProseMirror a) {
    padding-block: 3px;
  }
  .editor :global(hr) {
    border: 0;
    border-top: 1px solid var(--c-line);
    margin: 1rem 0;
  }
  .editor :global(table) {
    border-collapse: collapse;
    width: 100%;
    table-layout: fixed;
  }
  .editor :global(:is(td, th)) {
    border: 1px solid var(--c-line);
    padding: 0.25rem 0.5rem;
    vertical-align: top;
  }
  .editor :global(th) {
    background: var(--c-bg);
    text-align: left;
  }
  .editor :global(:is(td, th) > :last-child) {
    margin-bottom: 0;
  }
  .editor :global(ul[data-type="taskList"]) {
    list-style: none;
    padding-left: 0.25rem;
  }
  .editor :global(ul[data-type="taskList"] li) {
    display: flex;
    gap: 0.5rem;
  }
  .editor :global(ul[data-type="taskList"] li > div) {
    flex: 1;
    min-width: 0;
  }
  /* The box sits on the first line of the item, whatever block starts it. */
  .editor :global(ul[data-type="taskList"] li > label) {
    display: flex;
    align-items: center;
    height: 1.6em;
    margin: 0;
  }
  /* 24 px: a target that size needs no spacing to meet WCAG 2.5.8. */
  .editor :global(ul[data-type="taskList"] input[type="checkbox"]) {
    width: 1.5rem;
    height: 1.5rem;
    margin: 0;
  }
  .editor :global(li > * > p),
  .editor :global(li > p) {
    margin-bottom: 0.25rem;
  }
  .editor :global(.rt-embed) {
    margin: 0 0 0.75rem;
    padding: 0.5rem 0.75rem;
    border: 1px dashed var(--c-border);
    border-radius: 4px;
    color: var(--c-muted);
  }
  .editor :global(.ProseMirror-selectednode) {
    outline: 2px solid var(--c-focus);
  }
  /* The embeds (D17): a quiet frame, set apart from the text by its rule on the left. */
  .editor :global(.rt-node) {
    margin: 0 0 0.75rem;
    padding: 0.5rem 0.75rem 0.75rem;
    border: 1px solid var(--c-line);
    border-left: 3px solid var(--c-accent);
    border-radius: 4px;
    background: var(--c-bg);
    line-height: 1.5;
    white-space: normal;
    cursor: default;
  }
  .editor :global(.rt-node .head) {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    margin-bottom: 0.25rem;
  }
  .editor :global(.rt-node .kind) {
    flex: 1;
    font-weight: 600;
  }
  .editor :global(.rt-node .acts) {
    display: flex;
  }
  .editor :global(.rt-node .acts button) {
    display: grid;
    place-items: center;
    width: 2rem;
    min-height: 2rem;
    padding: 0;
    border: 0;
    border-radius: 4px;
    background: none;
    color: var(--c-muted);
  }
  .editor :global(.rt-node .acts button:hover:not(:disabled)) {
    background: var(--c-surface);
    color: var(--c-text);
  }
  .editor :global(.rt-node .acts .remove:hover) {
    color: var(--c-danger);
  }
  .editor :global(.rt-node .acts button:disabled) {
    opacity: 0.4;
    cursor: not-allowed;
  }
  /* Inside the editor, which is itself a target, a link needs 24 px of its own (WCAG 2.5.8). */
  .editor :global(.rt-node a) {
    display: inline-block;
    min-height: 1.5rem;
    line-height: 1.5rem;
  }
  .editor :global(.rt-node .fields) {
    margin-top: 0.5rem;
    padding-top: 0.75rem;
    border-top: 1px solid var(--c-line);
  }
</style>
