<script lang="ts">
  import { getContext, setContext } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { ApiError } from "#lib/api/errors.ts";
  import { FORM, type FormContext } from "#lib/fields/props.ts";
  import { editorFor } from "#lib/fields/registry.ts";
  import { clientCheck } from "#lib/form/checks.ts";
  import { t } from "#lib/i18n/t.ts";
  import { type Schema, session } from "#lib/session.svelte.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import DropZone from "./DropZone.svelte";
  import RequiredFields, { type Pending } from "./RequiredFields.svelte";
  import { askedFields, checkFile, nested, refusal, sendFile, sendUrl, uploadOf } from "./upload.ts";

  type State = "queued" | "sending" | "sizing" | "held" | "done" | "refused" | "cancelled";
  type Item = { key: number; name: string; state: State; loaded: number; total: number; reason: string; ctl?: AbortController };

  // Uploading into the library (D18): the drop zone, the details asked before sending, each
  // file's progress with a Cancel, a summary of the lot, and "Add from URL".
  let {
    schema,
    folder,
    note,
    onuploaded,
  }: {
    schema: Schema;
    /** The folder being viewed, which new files go into; unset at the top or without folders. */
    folder?: string;
    /** A line in the drop zone, such as where files go when it isn't the folder viewed. */
    note?: string;
    /** After each upload, the new document when it was stored. */
    onuploaded: (doc?: { id: string } & Record<string, unknown>) => void;
  } = $props();

  // The fields asked for here are the file's, not those of a form the library opened from: a
  // form of their own, so a picker names its field in the file's collection (`linkedFrom`).
  // What they ask for never sits in a list, so no row is read from `doc`.
  const outer = getContext<FormContext | undefined>(FORM);
  setContext<FormContext>(FORM, {
    mode: "create",
    links: new SvelteMap(),
    get fields() {
      return schema.fields;
    },
    get schemas() {
      return outer?.schemas ?? session.schemas;
    },
    invalid: new SvelteMap(),
    get source() {
      return schema.slug;
    },
    doc: () => ({}),
    sample: outer?.sample,
  });

  const upload = $derived(uploadOf(schema) ?? {});
  const asked = $derived(askedFields(schema));
  const fromUrl = $derived(upload.pasteURL !== false);
  let zone = $state<DropZone>();
  let items = $state<Item[]>([]);
  // Everything picked since the queue was last idle: the summary counts these.
  let batch = $state<number[]>([]);
  let pending = $state<Pending[]>([]);
  let status = $state("");
  let next = 0;
  // One queue for every pick, sent one at a time, so each gets the bandwidth and the
  // server's decode permits aren't hogged.
  const queue: Pending[] = [];
  let running = false;

  /** Opens the file picker. */
  export function open() {
    zone?.open();
  }

  const data = (values: Record<string, unknown>) => ({ ...nested(values), ...(folder ? { folder } : {}) });
  const settled = (s: State) => s === "done" || s === "refused" || s === "cancelled";
  const idle = () => !running && !pending.length;

  function summarise() {
    const lot = items.filter((i) => batch.includes(i.key));
    if (!idle() || !lot.length || !lot.every((i) => settled(i.state))) return;
    const n = (s: State) => lot.filter((i) => i.state === s).length;
    const parts = [t("media.uploaded", { count: n("done") })];
    if (n("refused")) parts.push(t("media.refused", { count: n("refused") }));
    if (n("cancelled")) parts.push(t("media.cancelledCount", { count: n("cancelled") }));
    status = `${parts.join(", ")}.`;
  }

  function pick(files: File[]) {
    if (idle()) {
      // A new lot: the last one's results give way to it.
      status = "";
      items = items.filter((i) => !settled(i.state));
      batch = [];
    }
    const fresh = files.map((file) => ({ file, reason: checkFile(file, upload) }));
    const refused: Item[] = fresh
      .filter((f) => f.reason)
      .map((f) => ({ key: next++, name: f.file.name, state: "refused", loaded: 0, total: 0, reason: f.reason! }));
    items = [...refused, ...items];
    batch = [...batch, ...refused.map((i) => i.key)];
    const ok = fresh.filter((f) => !f.reason).map((f) => ({ key: next++, file: f.file, values: {}, errors: {} }));
    // More picked while some wait for details join them; one at a time replaces it.
    if (asked.length && ok.length) pending = upload.bulkUpload ? [...pending, ...ok] : ok;
    else enqueue(ok);
    summarise();
  }

  /** Leaves the details form, giving focus back to where files are chosen. */
  function leave(lot: Pending[]) {
    pending = [];
    enqueue(lot);
    summarise();
    zone?.focus();
  }

  function enqueue(lot: Pending[]) {
    const queued: Item[] = lot.map((p) => ({ key: p.key, name: p.file.name, state: "queued", loaded: 0, total: p.file.size, reason: "" }));
    items = [...queued, ...items];
    batch = [...batch, ...queued.map((i) => i.key)];
    queue.push(...lot);
    if (!running) void pump();
  }

  async function pump() {
    running = true;
    for (let p = queue.shift(); p; p = queue.shift()) {
      const item = items.find((i) => i.key === p.key);
      if (!item || item.state !== "queued") continue;
      item.state = "sending";
      item.ctl = new AbortController();
      status = t("media.sending", { name: item.name });
      let made: ({ id: string } & Record<string, unknown>) | undefined;
      try {
        made = (await sendFile(schema.slug, p.file, data(p.values), {
          // Once the body is all sent the server may store it at any moment, so Cancel goes.
          onProgress: (loaded, total) => {
            // Sent again after a sign-in: the status line goes back to saying so.
            if (item.state === "held") status = t("media.sending", { name: item.name });
            Object.assign(item, { loaded, total, state: total && loaded >= total ? "sizing" : "sending" });
          },
          signal: item.ctl.signal,
          onHold: () => {
            Object.assign(item, { loaded: 0, state: "held" });
            status = t("media.held");
          },
        })) as { id: string } & Record<string, unknown>;
        item.state = "done";
      } catch (e) {
        item.state = e instanceof DOMException && e.name === "AbortError" ? "cancelled" : "refused";
        item.reason = refusal(e);
      }
      // Even a cancelled one: a server that already had it may have kept it.
      onuploaded(made);
    }
    running = false;
    summarise();
  }

  function cancel(item: Item) {
    if (item.state === "sending" || item.state === "held") item.ctl?.abort();
    else if (item.state === "queued") item.state = "cancelled";
  }

  // "Add from URL": its dialog's own state.
  let urlOpen = $state(false);
  let url = $state("");
  let urlValues = $state<Record<string, unknown>>({});
  let urlErrors = $state<Record<string, string[]>>({});
  let urlProblem = $state("");
  let adding = $state(false);
  const urlId = $props.id();

  function openUrl() {
    [url, urlValues, urlErrors, urlProblem, urlOpen] = ["", {}, {}, "", true];
  }

  async function add(e: SubmitEvent) {
    e.preventDefault();
    if (adding) return;
    urlErrors = {};
    urlProblem = "";
    if (!url.trim()) urlErrors.url = [t("check.required")];
    for (const { path, field } of asked) {
      const m = clientCheck(field, urlValues[path], { draft: false });
      if (m) urlErrors[path] = [m];
    }
    if (Object.keys(urlErrors).length) return;
    adding = true;
    try {
      const doc = await sendUrl(schema.slug, url.trim(), data(urlValues));
      urlOpen = false;
      status = t("media.added", { name: String(doc.filename ?? url) });
      onuploaded(doc as { id: string } & Record<string, unknown>);
    } catch (err) {
      const known = err instanceof ApiError ? err.errors.filter((x) => x.path === "file.url" || asked.some((a) => a.path === x.path)) : [];
      for (const x of known) urlErrors[x.path === "file.url" ? "url" : x.path] = [x.message];
      if (!known.length) urlProblem = refusal(err);
    } finally {
      adding = false;
    }
  }
</script>

<div class="uploads">
  <DropZone bind:this={zone} {upload} {note} onfiles={pick}>
    {#snippet extra()}
      {#if fromUrl}<button type="button" onclick={openUrl}>{t("media.fromUrl")}</button>{/if}
    {/snippet}
  </DropZone>

  {#if pending.length}
    <RequiredFields fields={asked} bind:items={pending} onupload={() => leave(pending)} oncancel={() => leave([])} />
  {/if}

  <!-- One polite line: which file is going, then how the lot went. -->
  <p class="status" role="status">{status}</p>

  {#if items.length}
    <ul class="queue" aria-label={t("media.uploads")}>
      {#each items as item (item.key)}
        <li class={item.state}>
          <span class="name">{item.name}</span>
          {#if item.state === "sizing"}
            <span class="note">{t("media.sizing")}</span>
          {:else if item.state === "sending" || item.state === "queued" || item.state === "held"}
            {#if item.state === "held"}
              <span class="note">{t("media.held")}</span>
            {:else}
              <progress
                max={item.total || undefined}
                value={item.state === "sending" && item.total ? item.loaded : undefined}
                aria-label={t("media.progress", { name: item.name })}
              ></progress>
            {/if}
            <button type="button" class="link" onclick={() => cancel(item)}>
              {t("media.cancel")} <span class="vh">{t("media.cancelOf", { name: item.name })}</span>
            </button>
          {:else if item.state === "done"}
            <span class="done">{t("media.done", { name: item.name })}</span>
          {:else if item.state === "cancelled"}
            <span class="note">{t("media.cancelledOne", { name: item.name })}</span>
          {:else}
            <span class="field-error">{t("media.refusedOne", { reason: item.reason })}</span>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

{#if urlOpen}
  <Dialog title={t("media.fromUrl")}>
    <form novalidate onsubmit={add}>
      <div class="field">
        <label for="{urlId}-url">{t("media.url")}</label>
        <input
          id="{urlId}-url"
          type="url"
          bind:value={url}
          aria-invalid={urlErrors.url ? "true" : undefined}
          aria-describedby={urlErrors.url ? `${urlId}-url-err` : `${urlId}-url-hint`}
        />
        {#if urlErrors.url}
          <p id="{urlId}-url-err" class="field-error">{urlErrors.url[0]}</p>
        {:else}
          <p id="{urlId}-url-hint" class="hint">{t("media.urlHint")}</p>
        {/if}
      </div>
      {#each asked as { path, field } (path)}
        {@const Editor = editorFor(field)!}
        <Editor
          {field}
          {path}
          bind:value={urlValues[path]}
          readOnly={false}
          errors={urlErrors[path] ?? []}
          access={{ create: true, update: true }}
        />
      {/each}
      {#if urlProblem}<p class="field-error" role="alert">{urlProblem}</p>{/if}
      <div class="actions">
        <button type="submit" class="primary" disabled={adding}>{adding ? t("media.adding") : t("media.add")}</button>
        <button type="button" onclick={() => (urlOpen = false)}>{t("media.cancel")}</button>
      </div>
    </form>
  </Dialog>
{/if}

<style>
  .uploads {
    margin-top: 1rem;
  }
  .status {
    margin: 0 0 0.75rem;
    font-weight: 600;
  }
  .status:empty {
    margin: 0;
  }
  .queue {
    margin: 0 0 1.25rem;
    padding: 0;
    list-style: none;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
  }
  .queue li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 0.25rem 1rem;
    align-items: center;
    padding: 0.5rem 0.75rem;
  }
  .queue li + li {
    border-top: 1px solid var(--c-line);
  }
  .name {
    overflow-wrap: anywhere;
    font-weight: 600;
  }
  .queue li > :not(.name, button) {
    grid-column: 1 / -1;
  }
  .queue li.sending > progress,
  .queue li.queued > progress {
    grid-column: 1;
    grid-row: 2;
    width: 100%;
  }
  .queue li > button {
    grid-column: 2;
    grid-row: 1 / span 2;
  }
  .done {
    color: var(--c-ok);
  }
  .note {
    color: var(--c-muted);
  }
  .link {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-danger);
    text-decoration: underline;
  }
  .field {
    margin: 0 0 1.25rem;
  }
  .field input {
    width: 100%;
    box-sizing: border-box;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
</style>
