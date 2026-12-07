<script lang="ts">
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import type { Schema } from "#lib/session.svelte.ts";
  import DropZone from "./DropZone.svelte";
  import ImageEdit from "./ImageEdit.svelte";
  import type { imageEdits } from "./crop.ts";
  import { checkFile, fileSize, refusal, sized, uploadOf } from "./upload.ts";

  type Doc = Record<string, unknown>;
  type Progress = { onProgress: (loaded: number, total: number) => void; signal?: AbortSignal; onHold?: () => void };

  // The file beside an upload collection's form (D18): what the server stored, read from the
  // document's data-only fields and never edited here, and Replace file. On create, the file
  // to send with the first save.
  let {
    schema,
    doc,
    mode,
    readOnly,
    file = $bindable(null),
    sending = null,
    errors = [],
    onreplace,
    onedit,
  }: {
    schema: Schema;
    /** The document as last read or saved. */
    doc: Doc;
    mode: "create" | "edit";
    /** No Replace file: the caller can't change this document. */
    readOnly: boolean;
    /** Create: the file picked to go with the first save. */
    file?: File | null;
    /** Create: how far the first save's file has gone. */
    sending?: { loaded: number; total: number } | null;
    /** Messages for the file, from the form's checks or the server. */
    errors?: string[];
    /** Sends `f` in place of the stored file; true once replaced, false when it wasn't sent
     * (the form needs fixing, or a stale answer was kept or reloaded). */
    onreplace?: (f: File, opts: Progress) => Promise<boolean>;
    /** Sends an image edit (crop, focal point); true once saved, false when it wasn't sent
     * (as for `onreplace`). A throw is the dialog's to show. */
    onedit?: (edits: NonNullable<ReturnType<typeof imageEdits>>, opts: { onHold: () => void }) => Promise<boolean>;
  } = $props();

  const upload = $derived(uploadOf(schema) ?? {});
  const id = $props.id();
  const str = (v: unknown) => (typeof v === "string" ? v : "");
  const num = (v: unknown) => (typeof v === "number" ? v : null);
  const pixels = (w: unknown, h: unknown) => (num(w) != null && num(h) != null ? t("media.pixels", { width: num(w)!, height: num(h)! }) : "");
  const url = $derived(str(doc.url));
  const image = $derived(str(doc.mimeType).startsWith("image/"));
  // The original, as this is the file's own page; the thumbnail when the original isn't readable.
  const preview = $derived(image ? url || str(doc.thumbnailURL) : "");
  // Each size the server made; a size it skipped (bigger than the image) holds only nulls.
  const sizes = $derived(
    Object.entries((doc.sizes ?? {}) as Record<string, Doc | null>).flatMap(([name, s]) =>
      s === null ? [{ name, url: "", dims: "", waiting: true }] : s && str(s.url) ? [{ name, url: str(s.url), dims: pixels(s.width, s.height), waiting: false }] : [],
    ),
  );
  const mayReplace = $derived(mode === "edit" && !readOnly && !upload.hideRemoveFile && !!onreplace);

  // Only what the server can cut and size, with its size known, where either edit is on.
  const mayEdit = $derived(
    mode === "edit" &&
      !readOnly &&
      !!onedit &&
      (upload.crop !== false || upload.focalPoint !== false) &&
      sized(doc.mimeType) &&
      !!url &&
      num(doc.width) != null &&
      num(doc.height) != null,
  );
  let editing = $state(false);
  let editButton = $state<HTMLButtonElement>();

  async function closeEdit(text = "") {
    editing = false;
    await tick();
    editButton?.focus();
    if (text) void say(text);
  }
  async function saveEdit(edits: NonNullable<ReturnType<typeof imageEdits>>, opts: { onHold: () => void }) {
    problem = "";
    const done = await onedit!(edits, opts);
    await closeEdit(done ? t("media.edited") : t("media.notEdited"));
  }

  type State = "idle" | "sending" | "sizing" | "held";
  let phase = $state<State>("idle");
  let loaded = $state(0);
  let total = $state(0);
  let sendingName = $state("");
  let problem = $state("");
  // One polite line: what happened to the file or the URL.
  let said = $state("");
  let ctl: AbortController | undefined;
  let zone = $state<DropZone>();

  async function say(text: string) {
    said = "";
    await tick();
    said = text;
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(new URL(url, location.href).href);
      void say(t("media.copied"));
    } catch {
      void say(t("media.copyFailed"));
    }
  }

  async function replace(f: File) {
    problem = "";
    said = "";
    const why = checkFile(f, upload);
    if (why) {
      problem = why;
      return;
    }
    ctl = new AbortController();
    [phase, loaded, total, sendingName] = ["sending", 0, f.size, f.name];
    try {
      const done = await onreplace!(f, {
        // Once the body is all sent the server may store it at any moment, so Cancel goes.
        onProgress: (l, n) => ([loaded, total, phase] = [l, n, n && l >= n ? "sizing" : "sending"]),
        signal: ctl.signal,
        onHold: () => (phase = "held"),
      });
      void say(done ? t("media.replaced") : t("media.keptOld"));
    } catch (e) {
      problem = t("media.notReplaced", { reason: refusal(e) });
    } finally {
      phase = "idle";
      ctl = undefined;
    }
  }

  function pick(files: File[]) {
    const f = files[0];
    problem = "";
    if (!f) return;
    const why = checkFile(f, upload);
    if (why) problem = why;
    else file = f;
  }

  // A picked image shows before it's sent; its address is let go when it changes.
  const local = $derived(file && file.type.startsWith("image/") ? URL.createObjectURL(file) : "");
  $effect(() => {
    const u = local;
    return () => {
      if (u) URL.revokeObjectURL(u);
    };
  });

  async function unpick() {
    file = null;
    await tick();
    zone?.focus();
  }
</script>

{#snippet progress(l: number, n: number, label: string)}
  {#if n && l >= n}
    <p class="note">{t("media.sizing")}</p>
  {:else}
    <progress max={n || undefined} value={n ? l : undefined} aria-label={label}></progress>
  {/if}
{/snippet}

<!-- A group, not a labelled section: axe on a region landmark in the sidebar crashed Firefox. -->
<div class="box file" role="group" aria-labelledby="{id}-title" data-path="file">
  <h2 id="{id}-title">{t("media.file")}</h2>
  {#if mode === "create"}
    {#if file}
      <div class="chosen">
        {#if local}<img src={local} alt="" />{/if}
        <p><span class="name">{file.name}</span> <span class="muted">{fileSize(file.size)}</span></p>
        {#if !sending}
          <button type="button" class="link" onclick={unpick}>{t("media.removeFile", { name: file.name })}</button>
        {/if}
      </div>
      {#if sending}{@render progress(sending.loaded, sending.total, t("media.progress", { name: file.name }))}{/if}
    {/if}
    {#if !sending && !upload.hideFileInputOnCreate}
      <DropZone bind:this={zone} upload={{ ...upload, bulkUpload: false }} onfiles={pick} describedby={errors.length ? `${id}-errors` : undefined} />
    {/if}
  {:else}
    <div class="preview">
      {#if preview}
        <img src={preview} alt={str(doc.alt)} />
      {:else}
        <span class="type">{(/\.([a-z0-9]{1,5})$/i.exec(str(doc.filename))?.[1] ?? "file").toUpperCase()}</span>
      {/if}
    </div>
    {#if url && !preview}
      <!-- The file itself, served by the API: not an admin page to resolve. -->
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
      <a class="open" href={url} target="_blank" rel="noopener noreferrer">{t("media.openFile")}<span class="vh">{t("fields.newTab")}</span></a>
    {/if}
    <dl>
      {#if str(doc.filename)}<div><dt>{t("media.fileName")}</dt><dd class="name">{str(doc.filename)}</dd></div>{/if}
      {#if str(doc.mimeType)}<div><dt>{t("media.type")}</dt><dd>{str(doc.mimeType)}</dd></div>{/if}
      {#if num(doc.filesize) != null}<div><dt>{t("media.size")}</dt><dd>{fileSize(num(doc.filesize)!)}</dd></div>{/if}
      {#if pixels(doc.width, doc.height)}<div><dt>{t("media.dimensions")}</dt><dd>{pixels(doc.width, doc.height)}</dd></div>{/if}
    </dl>
    {#if url}
      <label for="{id}-url">{t("media.address")}</label>
      <div class="url">
        <input id="{id}-url" type="text" readonly value={url} onfocus={(e) => e.currentTarget.select()} />
        <button type="button" onclick={copy}>{t("media.copy")}</button>
      </div>
    {/if}
    {#if sizes.length}
      <h3>{t("media.sizes")}</h3>
      <ul class="sizes">
        {#each sizes as s (s.name)}
          <li>
            {#if s.waiting}
              <span>{s.name}</span> <span class="muted">{t("media.sizing")}</span>
            {:else}
              <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
              <a href={s.url} target="_blank" rel="noopener noreferrer">{s.name}<span class="vh">{t("fields.newTab")}</span></a>
              <span class="muted">{s.dims}</span>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if mayReplace || mayEdit}
      <div class="replace">
        {#if mayEdit && phase === "idle"}
          <button type="button" bind:this={editButton} disabled={editing} onclick={() => (editing = true)}>{t("media.editImage")}</button>
        {/if}
        {#if mayReplace && phase === "idle"}
          <label class="button">
            {t("media.replace")}
            <input
              class="vh"
              type="file"
              accept={upload.mimeTypes?.length ? upload.mimeTypes.join(",") : undefined}
              onchange={(e) => {
                const f = e.currentTarget.files?.[0];
                // So choosing the same file again still counts as a change.
                e.currentTarget.value = "";
                if (f) void replace(f);
              }}
            />
          </label>
        {:else if mayReplace}
          {#if phase === "held"}
            <p class="note">{t("media.held")}</p>
          {:else if phase === "sending"}
            <p class="note sending">{t("media.sending", { name: sendingName })}</p>
            {@render progress(loaded, total, t("media.replaceProgress"))}
          {:else}
            {@render progress(loaded, total, t("media.replaceProgress"))}
          {/if}
          {#if phase !== "sizing"}
            <button type="button" class="link danger" onclick={() => ctl?.abort()}>
              {t("media.cancel")}<span class="vh"> {t("media.cancelReplace")}</span>
            </button>
          {/if}
        {/if}
      </div>
    {/if}
  {/if}
  {#if problem}<p class="field-error" role="alert">{problem}</p>{/if}
  {#if errors.length}<div id="{id}-errors">{#each errors as e, i (i)}<p class="field-error">{e}</p>{/each}</div>{/if}
  <p class="said" role="status">{said}</p>
  {#if editing}<ImageEdit {doc} {upload} onsave={saveEdit} onclose={() => closeEdit()} />{/if}
</div>

<style>
  .file {
    padding: 0.75rem 1rem;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  h2 {
    margin: 0 0 0.75rem;
    font-size: 1rem;
  }
  h3 {
    margin: 1rem 0 0.25rem;
    font-size: 0.875rem;
  }
  .preview {
    display: grid;
    place-items: center;
    height: min(18rem, 56vw);
    /* Edge to edge: out past the panel's own side padding. */
    margin: 0 -1rem;
    border-block: 1px solid var(--c-line);
    /* A checkerboard, so a transparent image's edges show. */
    background: repeating-conic-gradient(#eceef0 0 25%, #fff 0 50%) 0 0 / 16px 16px;
    overflow: hidden;
  }
  .preview img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .type {
    font-size: 2rem;
    font-weight: 600;
    color: var(--c-muted);
  }
  .open {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
    margin-top: 0.5rem;
  }
  dl {
    display: grid;
    gap: 0.375rem;
    margin: 0.75rem 0 0;
  }
  dl div {
    display: grid;
    grid-template-columns: 6.5rem minmax(0, 1fr);
    gap: 0.5rem;
  }
  dt {
    color: var(--c-muted);
  }
  dd {
    margin: 0;
  }
  .name {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  label {
    margin-top: 0.75rem;
    font-size: 0.875rem;
  }
  .url {
    display: flex;
    gap: 0.375rem;
  }
  .url input {
    min-width: 0;
    font-family: var(--font-mono);
    font-size: 0.8125rem;
  }
  .url button {
    flex: none;
  }
  .sizes {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .sizes li {
    display: flex;
    justify-content: space-between;
    gap: 0.5rem;
    min-height: 1.75rem;
    align-items: center;
  }
  .sizes a {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
  }
  .muted,
  .note {
    color: var(--c-muted);
  }
  .note {
    margin: 0;
  }
  .replace {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
    margin-top: 1rem;
  }
  .replace progress {
    flex: 1;
  }
  .sending {
    flex-basis: 100%;
    overflow-wrap: anywhere;
  }
  /* A label, made to look like the buttons beside it. */
  .button {
    display: inline-flex;
    align-items: center;
    box-sizing: border-box;
    margin: 0;
    font-size: inherit;
    font-weight: 400;
    cursor: pointer;
  }
  .button:has(input:focus-visible) {
    outline: 2px solid var(--c-focus);
    outline-offset: 2px;
  }
  .chosen {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 0.25rem 0.75rem;
    align-items: center;
    margin-bottom: 0.75rem;
  }
  .chosen img {
    grid-row: span 2;
    width: 3.5rem;
    height: 3.5rem;
    object-fit: cover;
    border-radius: 4px;
    border: 1px solid var(--c-line);
  }
  .chosen p {
    margin: 0;
  }
  .chosen button {
    justify-self: start;
  }
  .link {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
  }
  .danger {
    color: var(--c-danger);
  }
  .said {
    margin: 0.5rem 0 0;
    font-weight: 600;
  }
  .said:empty {
    margin: 0;
  }
  .file :global(.zone) {
    margin: 0;
  }
  progress {
    width: 100%;
  }
</style>
