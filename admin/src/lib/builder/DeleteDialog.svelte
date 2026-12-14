<script lang="ts">
  import "./text.ts";
  import "./delete-text.ts";
  import { tick } from "svelte";
  import { goto } from "$app/navigation";
  import { request } from "#lib/api/client.ts";
  import { ApiError, networkError } from "#lib/api/errors.ts";
  import { follow, type JobState, type JobStatus } from "#lib/api/jobs.ts";
  import { t } from "#lib/i18n/t.ts";
  import { builderHref, typesHref } from "#lib/nav.ts";
  import { fieldLabel, humanise, labelOf } from "#lib/schema/labels.ts";
  import { announceSchemas, errorText, loadSession, type Problem, type Schema, type SchemaEntry } from "#lib/session.svelte.ts";
  import Dialog from "#lib/ui/Dialog.svelte";
  import { deletePreview, deleteSchema, referrersOf, type DeletePreview, type Outcome, type Referrer } from "./changes.ts";
  import { everyPath } from "./linked.ts";
  import { inSentence } from "./types.ts";

  // Deleting a content type (D16). A collection or global: the delete preview's counts, then
  // the name typed to confirm; anything depending on it leaves no delete button, only links to
  // change it. A shared block, which holds nothing: a plain confirm. Nothing is sent until the
  // person has confirmed; once sent, it can't be taken back, so there's no Cancel meanwhile.
  let {
    schema,
    version,
    world,
    onclose,
    ondeleted,
  }: { schema: Schema; version: number; world: SchemaEntry[]; onclose: () => void; ondeleted?: () => void } = $props();
  const uid = $props.id();
  const slug = $derived(schema.slug);
  const kind = $derived(schema.kind ?? "collection");
  const labels = $derived(labelOf(schema));
  const name = $derived(kind === "collection" ? labels.plural : labels.singular);
  const noun = $derived({ singular: inSentence(labels.singular), plural: inSentence(labels.plural) });

  let preview = $state<DeletePreview>();
  let referrers = $state<Referrer[]>([]);
  let problem = $state<Problem>();
  let busy = $state<false | "deleting" | "job">(false);
  // A queued delete's state, as the review dialog shows a queued save's.
  let jobState = $state<JobState>();
  let typed = $state("");
  let mismatch = $state(false);
  let downloading = $state(false);
  let box = $state<HTMLElement>();
  let input = $state<HTMLInputElement>();
  const stop = new AbortController();
  $effect(() => () => stop.abort());

  const focusFirst = async () => {
    await tick();
    (box?.querySelector<HTMLElement>("[data-focus]") ?? box?.querySelector<HTMLElement>("button"))?.focus();
  };

  $effect(() => {
    if (kind === "block") return void focusFirst();
    deletePreview(slug)
      .then((p) => {
        if (stop.signal.aborted) return;
        preview = p;
        referrers = p.referrers;
        void focusFirst();
      })
      .catch((e: unknown) => {
        if (!stop.signal.aborted) problem = errorText(e);
      });
  });

  /** "Posts › Product": the type, and the field at the referrer's path when it has one. */
  function place(r: Referrer): string {
    const e = world.find((x) => x.schema.slug === r.slug);
    if (!e) return r.slug;
    const { singular, plural } = labelOf(e.schema);
    const type = e.schema.kind === "global" ? singular : plural;
    if (!r.path) return type;
    const f = everyPath(e.schema.fields, world).find(([p]) => p === r.path)?.[1];
    return t("builder.settings.usedAt", { type, field: f ? fieldLabel(f) : humanise(r.path.split(".").at(-1) ?? r.path) });
  }
  // Once per type and place: a referrer the server lists twice (by path and by check) is one link.
  // One named indirectly (an access rule, a join's filter) carries the server's words for what
  // it is, as its type's name alone doesn't say what to change.
  const places = $derived(
    referrers
      .map((r) => ({ slug: r.slug, text: place(r), note: !r.path && r.message ? r.message : undefined }))
      .filter((p, i, all) => all.findIndex((x) => x.text === p.text && x.note === p.note) === i),
  );
  // The sentence around the links, split where each goes.
  const why = $derived(
    t("builder.delete.referrers", { count: places.length })
      .split(/(\{first\}|\{rest\})/)
      .filter(Boolean),
  );

  const lines = $derived.by(() => {
    const p = preview;
    if (!p) return [];
    const out: string[] = [];
    const total = p.documents + p.trashed;
    if (kind === "global") {
      if (total || p.versions) out.push(t("builder.delete.global", { name }) + (p.versions ? t("builder.delete.versions", { count: p.versions }) : ""));
    } else if (total || p.versions) {
      out.push(
        t("builder.delete.documents", { count: total, ...noun }) +
          (p.trashed ? t("builder.delete.inTrash", { count: p.trashed }) : "") +
          (p.versions ? t("builder.delete.versions", { count: p.versions }) : ""),
      );
    }
    if (p.files) out.push(t("builder.delete.files", { count: p.files }));
    if (p.foldersWidened.length) out.push(t("builder.delete.folders", { count: p.foldersWidened.length }));
    out.push(t("builder.delete.gone", { name, api: kind === "global" ? `/api/globals/${slug}` : `/api/${slug}` }));
    return out;
  });
  const downloadText = $derived(
    !preview?.documents ? "" : kind === "global" ? t("builder.delete.downloadGlobal", { name }) : t("builder.delete.download", { count: preview.documents, ...noun }),
  );
  const [beforeDownload, afterDownload] = $derived(t("builder.delete.firstIf").split("{download}"));

  async function download() {
    downloading = true;
    problem = undefined;
    try {
      const { downloadAll, saveBlob } = await import("./download.ts");
      saveBlob(await downloadAll(schema, stop.signal), `${slug}.json`);
    } catch (e) {
      if (!stop.signal.aborted) problem = errorText(e);
    } finally {
      downloading = false;
    }
  }

  /** A delete whose answer was lost: gone means done; a queued delete is followed. */
  async function lost(): Promise<Outcome<null>> {
    let entry: SchemaEntry;
    try {
      entry = await request<SchemaEntry>("GET", `/api/admin/collections/${encodeURIComponent(slug)}`, { signal: stop.signal });
    } catch (e) {
      if (e instanceof ApiError && e.status === 404) return { done: null };
      throw networkError();
    }
    if (entry.pendingJob?.kind === "schema_delete") return { job: entry.pendingJob as JobStatus };
    throw networkError();
  }

  async function remove() {
    // The typed name is the confirm: until it matches, nothing is sent (3.3.1).
    if (kind !== "block" && typed.trim() !== name) {
      mismatch = true;
      input?.focus();
      return;
    }
    busy = "deleting";
    problem = undefined;
    try {
      let out: Outcome<null>;
      try {
        out = await deleteSchema(slug, { schemaVersion: version, confirm: kind !== "block" });
      } catch (e) {
        if (!(e instanceof ApiError && e.status === 0)) throw e;
        out = await lost();
      }
      if ("job" in out) {
        busy = "job";
        jobState = out.job.state;
        await follow(out.job.id, { signal: stop.signal, onState: (s) => (jobState = s) });
      }
      await loadSession();
      announceSchemas();
      ondeleted?.();
      await goto(typesHref(), { state: { deleted: t("builder.delete.done", { name }) } });
    } catch (e) {
      if (stop.signal.aborted) return;
      busy = false;
      // Something came to depend on it since the preview: the dialog says what, with no delete.
      const now = referrersOf(e);
      if (now?.length) {
        referrers = now;
        void focusFirst();
        return;
      }
      problem = errorText(e);
      void focusFirst();
    }
  }
</script>

<Dialog title={t("builder.delete.title", { name })} wide>
  <div bind:this={box}>
    {#if kind !== "block" && !preview && !problem}
      <p role="status">{t("builder.delete.checking")}</p>
    {:else if busy}
      <p role="status">{t("builder.delete.deleting", { name })}</p>
      {#if busy === "job"}
        <p>{t("builder.delete.big")}</p>
        <p class="small" role="status">{jobState === "queued" ? t("builder.review.state.queued") : t("builder.review.state.running")}</p>
      {/if}
    {:else if places.length}
      <p>
        {#each why as part, i (i)}
          {#if part === "{first}"}
            <a href={builderHref(places[0].slug, { tab: "fields" })}>{places[0].text}</a>{#if places[0].note}{t("builder.delete.because", { reason: places[0].note })}{/if}
          {:else if part === "{rest}"}
            {#each places.slice(1) as p, j (`${p.text}|${p.note}`)}{#if j}{t("builder.settings.listSep")}{/if}<a href={builderHref(p.slug, { tab: "fields" })}>{p.text}</a>{#if p.note}{t("builder.delete.because", { reason: p.note })}{/if}{/each}
          {:else}{part}{/if}
        {/each}
      </p>
    {:else if kind === "block"}
      <p>{t("builder.delete.blockIntro")}</p>
    {:else if preview}
      <p>{t("builder.delete.intro")}</p>
      <ul>
        {#each lines as line (line)}<li>{line}</li>{/each}
      </ul>
      <p>
        {t("builder.delete.noUndo")}
        {#if downloadText}
          {beforeDownload}<button type="button" class="link" disabled={downloading} aria-describedby="{uid}-small" onclick={download}
            >{downloadText}</button
          >{afterDownload}
        {/if}
      </p>
      {#if downloadText}<p class="small" id="{uid}-small">{downloading ? t("builder.delete.downloading") : t("builder.delete.smallPrint")}</p>{/if}
      <label for="{uid}-confirm">{t("builder.delete.typeToConfirm", { name })}</label>
      <input
        id="{uid}-confirm"
        type="text"
        autocomplete="off"
        spellcheck="false"
        data-focus
        bind:this={input}
        bind:value={typed}
        aria-invalid={mismatch ? "true" : undefined}
        aria-describedby={mismatch ? `${uid}-mismatch` : undefined}
        oninput={() => (mismatch = false)}
        onkeydown={(e) => e.key === "Enter" && void remove()}
      />
      {#if mismatch}<p class="field-error" id="{uid}-mismatch">{t("builder.delete.mismatch", { name })}</p>{/if}
    {/if}
    {#if problem && !busy}
      <div role="alert">
        <p class="field-error">{problem.text}</p>
        {#if problem.requestId}<p class="small">{t("errors.requestId", { id: problem.requestId })}</p>{/if}
      </div>
    {/if}
    {#if !busy}
      <div class="buttons">
        <button type="button" data-focus={places.length || kind === "block" ? "" : undefined} onclick={onclose}>{t("builder.delete.cancel")}</button>
        {#if !places.length && (kind === "block" || preview)}
          <button type="button" class="danger" onclick={remove}>
            {kind === "block" ? t("builder.delete.blockPrimary", { name }) : t("builder.delete.primary", { name })}
          </button>
        {/if}
      </div>
    {/if}
  </div>
</Dialog>

<style>
  p {
    margin: 0 0 0.75rem;
    overflow-wrap: anywhere;
  }
  ul {
    margin: 0 0 0.75rem;
    padding-left: 1.25rem;
  }
  li {
    padding: 0.125rem 0;
    overflow-wrap: anywhere;
  }
  a {
    display: inline-block;
    min-height: 24px;
  }
  .small {
    margin-top: -0.5rem;
    font-size: 0.875rem;
    color: var(--c-muted);
  }
  button.link {
    min-height: 24px;
    padding: 0;
    border: 0;
    background: none;
    color: var(--c-accent);
    text-decoration: underline;
    text-align: left;
  }
  label {
    margin-top: 0.5rem;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
  .danger {
    border-color: var(--c-danger);
    background: var(--c-danger);
    color: #fff; /* 6.6:1 on --c-danger */
    font-weight: 600;
  }
</style>
