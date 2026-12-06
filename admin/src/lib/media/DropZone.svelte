<script lang="ts">
  import type { Snippet } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { fileSize, type UploadOptions } from "./upload.ts";

  // Where files are dropped or chosen (D18). The real file input is the keyboard's way in:
  // it takes focus and opens the picker on Enter or Space, so no path is drag-only.
  let {
    upload,
    onfiles,
    extra,
    note,
    describedby,
  }: {
    upload: UploadOptions;
    onfiles: (files: File[]) => void;
    extra?: Snippet;
    /** A line under the hint. */
    note?: string;
    /** The id of a message outside the zone about the file, such as the form's error for it. */
    describedby?: string;
  } = $props();

  const bulk = $derived(upload.bulkUpload === true);
  const types = $derived(upload.mimeTypes ?? []);
  // Types as people name them; anything else is shown as written.
  const kinds: Record<string, string> = {
    "image/*": t("media.kind.images"),
    "video/*": t("media.kind.videos"),
    "audio/*": t("media.kind.audio"),
    "application/pdf": t("media.kind.pdfs"),
  };
  const list = new Intl.ListFormat("en");
  // The first one starts the sentence.
  const cap = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
  const hint = $derived.by(() => {
    const what = types.length ? list.format([...new Set(types.map((m) => kinds[m.toLowerCase()] ?? m))]) : t("media.anyType");
    const limit = upload.filesizeLimit;
    if (limit == null) return cap(t("media.accepts", { what }));
    const size = fileSize(limit);
    return cap(bulk ? t("media.acceptsUpToEach", { what, size }) : t("media.acceptsUpTo", { what, size }));
  });
  let input = $state<HTMLInputElement>();
  let over = $state(false);
  let problem = $state("");

  /** Opens the file picker, as the Upload button by the heading does. */
  export function open() {
    input?.click();
  }

  /** Puts focus back on the file input, where files are chosen. */
  export function focus() {
    input?.focus();
  }

  function take(list: FileList | File[] | null | undefined) {
    const files = [...(list ?? [])];
    problem = "";
    if (!files.length) return;
    if (files.length > 1 && !bulk) {
      problem = t("media.oneAtATime");
      return;
    }
    onfiles(files);
  }

  function drop(e: DragEvent) {
    e.preventDefault();
    over = false;
    take(e.dataTransfer?.files);
  }
</script>

<div
  class="zone"
  class:over
  role="group"
  aria-label={t("media.upload")}
  ondragover={(e) => {
    e.preventDefault();
    over = true;
  }}
  ondragleave={() => (over = false)}
  ondrop={drop}
>
  <p>
    {bulk ? t("media.dropMany") : t("media.dropOne")}
    <label class="button">
      {bulk ? t("media.chooseMany") : t("media.chooseOne")}
      <input
        bind:this={input}
        class="vh"
        type="file"
        multiple={bulk}
        aria-describedby={describedby}
        aria-invalid={describedby ? "true" : undefined}
        accept={types.length ? types.join(",") : undefined}
        onchange={(e) => {
          take(e.currentTarget.files);
          // So choosing the same file again still counts as a change.
          e.currentTarget.value = "";
        }}
      />
    </label>
    {@render extra?.()}
  </p>
  <p class="hint">{hint}</p>
  {#if note}<p class="hint">{note}</p>{/if}
  {#if problem}<p class="field-error" role="alert">{problem}</p>{/if}
</div>

<style>
  .zone {
    margin: 0 0 1.25rem;
    padding: 1.25rem 1rem;
    border: 2px dashed var(--c-border);
    border-radius: 8px;
    background: var(--c-surface);
    text-align: center;
    transition: background-color 120ms, border-color 120ms;
  }
  .over {
    border-color: var(--c-accent);
    background: var(--c-accent-soft);
  }
  p {
    margin: 0;
  }
  .hint {
    margin-top: 0.5rem;
  }
  p:first-child {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
    justify-content: center;
  }
  /* A label, made to look like the buttons beside it. */
  .button {
    display: inline-flex;
    align-items: center;
    box-sizing: border-box;
    margin: 0;
    font-weight: 400;
    cursor: pointer;
  }
  /* The input is out of sight, so its focus ring shows on the button-like label around it. */
  .button:has(input:focus-visible) {
    outline: 2px solid var(--c-focus);
    outline-offset: 2px;
  }
</style>
