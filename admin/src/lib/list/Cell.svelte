<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { session, type Schema } from "#lib/session.svelte.ts";
  import { processing, uploadOf } from "#lib/media/upload.ts";
  import { fieldOf, plainText } from "./columns.ts";

  type Doc = { id: string } & Record<string, unknown>;
  let { schema, column, doc }: { schema: Schema; column: string; doc: Doc } = $props();

  const dates = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" });
  const numbers = new Intl.NumberFormat("en");
  const statuses: Record<string, string> = {
    draft: t("list.status.draft"),
    published: t("list.status.published"),
    scheduled: t("list.status.scheduled"),
  };

  const field = $derived(fieldOf(schema, column));
  const upload = $derived(uploadOf(schema));
  // A dotted column (`author.name`) reads through the populated link.
  const value = $derived(column.split(".").reduce<unknown>((v, k) => (v as Record<string, unknown> | null)?.[k], doc));

  const date = (v: unknown) => (typeof v === "string" && !Number.isNaN(Date.parse(v)) ? dates.format(new Date(v)) : "");
  const many = (v: unknown) => (Array.isArray(v) ? v : v == null ? [] : [v]);

  /** A linked document as `depth=1` gives it: populated, or only its id when unreadable. */
  function linked(v: unknown, relationTo: unknown): { title: string; thumb?: string } {
    // Polymorphic links come as {relationTo, value}.
    const poly = v && typeof v === "object" && "relationTo" in v ? (v as { relationTo: string; value: unknown }) : undefined;
    const slug = poly?.relationTo ?? (typeof relationTo === "string" ? relationTo : "");
    const d = poly ? poly.value : v;
    if (!d || typeof d !== "object") return { title: String(d ?? "") };
    const target = session.schemas.find((e) => e.schema.slug === slug)?.schema;
    const linkedDoc = d as Doc;
    const filename = typeof linkedDoc.filename === "string" ? linkedDoc.filename : undefined;
    const thumb = typeof linkedDoc.thumbnailURL === "string" ? linkedDoc.thumbnailURL : undefined;
    return { title: filename ?? (target ? titleOf(target, linkedDoc) : linkedDoc.id), thumb };
  }

  function label(v: unknown): string {
    const options = (field?.options ?? []) as (string | { label?: string; value: string })[];
    const o = options.find((o) => (typeof o === "string" ? o : o.value) === v);
    return typeof o === "object" ? (o.label ?? o.value) : String(v);
  }

  const kind = $derived(field?.type ?? (column === "status" ? "status" : column.endsWith("At") ? "date" : "text"));
</script>

{#if value == null || value === ""}
  <!-- nothing stored -->
{:else if column === "filename" && upload}
  <!-- The filename beside it names the file, so the picture adds nothing to read out. -->
  {#if typeof doc.thumbnailURL === "string"}<img src={doc.thumbnailURL} alt="" width="32" height="32" />{/if}<span>{String(value)}</span>
  {#if upload && processing(doc, upload)}<span class="processing">{t("media.processing")}</span>{/if}
{:else if kind === "relationship" || kind === "upload"}
  {#each many(value).map((v) => linked(v, field?.relationTo)) as link, i (i)}
    {#if i}<span>, </span>{/if}
    {#if link.thumb}<img src={link.thumb} alt="" width="32" height="32" />{/if}<span>{link.title}</span>
  {/each}
{:else if kind === "date"}
  <time datetime={String(value)}>{date(value)}</time>
{:else if kind === "status"}
  {statuses[String(value)] ?? String(value)}
{:else if kind === "boolean"}
  {value ? t("list.yes") : t("list.no")}
{:else if kind === "number"}
  {many(value)
    .map((v) => (typeof v === "number" ? numbers.format(v) : String(v)))
    .join(", ")}
{:else if kind === "select" || kind === "radio"}
  {many(value).map(label).join(", ")}
{:else if kind === "richText"}
  {plainText(value, 80)}
{:else if kind === "array" || kind === "blocks"}
  {t("list.rows", { count: many(value).length })}
{:else if kind === "json" || kind === "code" || (typeof value === "object" && !Array.isArray(value)) || many(value).some((v) => typeof v === "object")}
  {t("list.object")}
{:else}
  {many(value).map(String).join(", ")}
{/if}

<style>
  img {
    vertical-align: middle;
    margin-right: 0.375rem;
    object-fit: cover;
    border-radius: 2px;
  }
  /* Inline-block, so the title link's underline doesn't run under it. */
  .processing {
    display: inline-block;
    margin-left: 0.5rem;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
</style>
