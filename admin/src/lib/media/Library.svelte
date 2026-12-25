<script lang="ts">
  import { t } from "#lib/i18n/t.ts";
  import { docHref } from "#lib/nav.ts";
  import type { Schema } from "#lib/session.svelte.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import { undoChange } from "#lib/list/bulk.ts";
  import { may } from "#lib/list/access.ts";
  import type { DocAccess } from "#lib/edit/save.ts";
  import { processing, uploadOf } from "./upload.ts";

  type Doc = { id: string } & Record<string, unknown>;
  type Folder = { id: string; name: string; count?: number };

  // The library's grid (D18): folders as tiles first, then each file as its thumbnail, or
  // its type where there's none, named by its filename.
  let {
    schema,
    label,
    docs,
    folders,
    folderHref,
    more = 0,
    loadingMore = false,
    onmore,
    own,
    held = () => undefined,
    busy = false,
    ontrash,
    picked,
    pickable = () => true,
    onpick,
    inert = false,
  }: {
    schema: Schema;
    label: string;
    docs: Doc[];
    folders: Folder[];
    folderHref: (id: string) => string;
    /** Folders not shown yet. */
    more?: number;
    loadingMore?: boolean;
    onmore?: () => void;
    /** Each file's own answer, where the list read them (`rowAccess`). */
    own?: Map<string, DocAccess>;
    /** "{name} is editing" for a file someone else holds the lock on (D10, P38). */
    held?: (doc: Doc) => string | undefined;
    busy?: boolean;
    ontrash?: (doc: Doc) => void;
    /** Whether a file is picked for a bulk action; without it, no checkboxes show. */
    picked?: (id: string) => boolean;
    /** Whether a file gets a checkbox at all. */
    pickable?: (id: string) => boolean;
    onpick?: (doc: Doc, on: boolean) => void;
    /** Another list is being read: a pick now would be of the files about to go. */
    inert?: boolean;
  } = $props();

  const upload = $derived(uploadOf(schema) ?? {});
  const str = (v: unknown) => (typeof v === "string" ? v : "");
  // What a file without a thumbnail shows: its extension, else its type's second half.
  const kind = (d: Doc) => (/\.([a-z0-9]{1,5})$/i.exec(str(d.filename))?.[1] ?? str(d.mimeType).split("/")[1] ?? "").toUpperCase() || "FILE";
</script>

<ul class="grid" aria-label={label}>
  {#each folders as f (f.id)}
    <li class="tile folder">
      <!-- Same address with a folder: SvelteKit keeps the page, so `resolve` adds nothing. -->
      <!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
      <a href={folderHref(f.id)} data-sveltekit-reset="false">
        <span class="preview"><Icon name="folder" /></span>
        <span class="name">{f.name}</span>
      </a>
      <span class="meta">{f.count === undefined ? "…" : t("list.items", { count: f.count })}</span>
    </li>
  {/each}
  {#if more > 0}
    <li class="tile more">
      <button type="button" class="link" disabled={loadingMore} onclick={onmore}>{t("list.folders.more", { count: more })}</button>
    </li>
  {/if}
  {#each docs as d (d.id)}
    {@const name = str(d.filename) || d.id}
    {@const thumb = str(d.thumbnailURL)}
    {@const mine = may(schema.slug, "update", own, d.id)}
    {@const by = held(d)}
    <li class="tile" class:on={picked?.(d.id)}>
      {#if picked && pickable(d.id)}
        <label class="pick">
          <input
            type="checkbox"
            checked={picked(d.id)}
            aria-disabled={inert || undefined}
            onchange={(e) => {
              // Focusable still, so the switch doesn't drop focus; the change is undone.
              if (inert) undoChange(e.currentTarget);
              else onpick?.(d, e.currentTarget.checked);
            }}
          />
          <span class="vh">{t("bulk.select", { title: name })}</span>
        </label>
      {/if}
      <a href={docHref(schema.slug, d.id)}>
        <span class="preview">
          {#if thumb}
            <img src={thumb} alt={str(d.alt)} loading="lazy" />
          {:else}
            <span class="type">{kind(d)}</span>
          {/if}
        </span>
        <!-- The lock's words are in the link, so its name says them too: "menu.pdf, Ana is editing". -->
        <span class="name">{#if by}<Icon name="lock" />{/if}{name}{#if by}<span class="vh">,</span>{/if}</span>
        {#if by}<span class="meta held">{by}</span>{/if}
        {#if processing(d, upload)}<span class="meta">{t("media.processing")}</span>{/if}
        {#if !mine}<span class="meta">{t("list.viewOnly")}</span>{/if}
      </a>
      {#if may(schema.slug, "delete", own, d.id)}
        <button type="button" class="link trash" disabled={busy} onclick={() => ontrash?.(d)}>
          {t("list.trash")} <span class="vh">{name}</span>
        </button>
      {/if}
    </li>
  {/each}
</ul>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(9.5rem, 1fr));
    gap: 1rem;
    margin: 0 0 1rem;
    padding: 0;
    list-style: none;
  }
  .tile {
    display: flex;
    flex-direction: column;
    min-width: 0;
    border: 1px solid var(--c-line);
    border-radius: 8px;
    background: var(--c-surface);
    overflow: hidden;
  }
  .tile {
    position: relative;
  }
  .tile.on {
    border-color: var(--c-accent);
    box-shadow: 0 0 0 1px var(--c-accent);
  }
  /* Over the picture's corner, on a backing of its own so it shows on any image. */
  .pick {
    position: absolute;
    top: 0.375rem;
    left: 0.375rem;
    z-index: 1;
    display: grid;
    place-items: center;
    width: 1.75rem;
    height: 1.75rem;
    margin: 0;
    border-radius: 4px;
    background: var(--c-surface);
    box-shadow: 0 0 0 1px var(--c-line);
    cursor: pointer;
  }
  .pick input {
    width: 1.125rem;
    height: 1.125rem;
    margin: 0;
    accent-color: var(--c-accent);
    cursor: pointer;
  }
  .tile:has(a:hover) {
    border-color: var(--c-border);
  }
  .tile a {
    display: flex;
    flex-direction: column;
    flex: 1;
    color: var(--c-text);
    text-decoration: none;
  }
  .tile a:focus-visible {
    outline-offset: -2px;
  }
  .preview {
    display: grid;
    place-items: center;
    aspect-ratio: 1;
    background: var(--c-bg);
    border-bottom: 1px solid var(--c-line);
    color: var(--c-muted);
  }
  .preview img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .folder .preview :global(svg) {
    width: 3rem;
    height: 3rem;
    stroke-width: 1.5;
  }
  /* A file with no picture shows its type, set large, as the picture. */
  .type {
    font-size: 1.75rem;
    font-weight: 600;
    letter-spacing: 0.02em;
    color: var(--c-muted);
  }
  .name {
    padding: 0.5rem 0.75rem 0;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .meta {
    padding: 0.125rem 0.75rem 0;
    color: var(--c-muted);
    font-size: 0.875rem;
  }
  .name :global(svg.icon) {
    margin-right: 0.25rem;
    vertical-align: -0.2em;
  }
  /* The lock's words show on hover and focus, and always on a narrow or touch screen, as the
     list's do. Opacity, not visibility, keeps them in the link's name. */
  @media (min-width: 960px) and (hover: hover) {
    .tile:not(:hover):not(:focus-within) .held {
      opacity: 0;
    }
  }
  .tile > a {
    padding-bottom: 0.5rem;
  }
  .tile > a + .meta {
    margin-top: -0.375rem;
    padding-bottom: 0.5rem;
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
  .trash {
    align-self: flex-start;
    margin: 0 0.75rem 0.5rem;
    color: var(--c-danger);
    font-size: 0.875rem;
  }
  .more {
    display: grid;
    place-items: center;
    padding: 1rem;
  }
</style>
