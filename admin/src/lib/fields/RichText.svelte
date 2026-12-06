<script lang="ts">
  import { untrack } from "svelte";
  import { canonicalJson } from "#lib/form/canonical.ts";
  import { t } from "#lib/i18n/t.ts";
  import { fieldLabel } from "#lib/schema/labels.ts";
  import type { Editor } from "#lib/richtext/editor.ts";
  import { canonical, disallowed, normalise, plainText, refusedHrefs, type StoredDoc } from "#lib/richtext/normalise.ts";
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

  /** Makes the editor in `host`, as editable as the field is now; a field that turns read-only
   * or back gets a new one, since links render differently in each. */
  function mount(host: HTMLElement) {
    let gone = false;
    let mine: Editor | undefined;
    untrack(() => {
      (async () => {
        const kit = await import("#lib/richtext/editor.ts");
        if (gone) return;
        load = kit.load;
        const stored = value;
        holds = key(stored);
        const e = await kit.createEditor(host, {
          value: stored,
          features,
          editable: !readOnly,
          attributes: attrs,
          onUserChange: (json) => {
            let next: StoredDoc;
            try {
              next = canonical(normalise(json, field, form.links));
            } catch (err) {
              // The value stays the last good one, and the form can't be saved or left quietly.
              unsaveable = err instanceof Error ? err.message : String(err);
              return;
            }
            unsaveable = "";
            holds = canonicalJson(next);
            value = next;
            form.edited?.(path);
          },
          onContentError: () => (phase = "broken"),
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
    try {
      load(e, untrack(() => value));
    } catch {
      broken();
    }
  });
</script>

<Field {field} {errors} {readOnly} {compact}>
  {#snippet children(a)}
    <div class="rich" {@attach () => labelFocus(a.id)}>
      {#if phase === "broken"}
        <p class="notice" id="{a.id}-broken">{t("richtext.cantEdit")}</p>
        <div class="fallback" role="region" aria-label={fieldLabel(field)} aria-describedby="{a.id}-broken">{plainText(value)}</div>
      {:else}
        <p class={["notice", !notice && "vh"]} id="{a.id}-notice" role="status">{notice}</p>
        {#if phase === "loading"}<p class="hint">{t("richtext.loading")}</p>{/if}
        {#if phase === "failed"}<p class="field-error">{t("richtext.loadFailed")}</p>{/if}
        {#key readOnly}
          <div class="editor" class:ro={readOnly} {@attach mount} {@attach () => void (attrs = aria(a, a.id))}></div>
        {/key}
        {#if unsaveable}<p class="field-error" id="{a.id}-unsaveable">{t("richtext.unsaveable", { detail: unsaveable })}</p>{/if}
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
</style>
