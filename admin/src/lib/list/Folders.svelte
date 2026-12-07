<script lang="ts">
  import { tick } from "svelte";
  import type { ResolvedPathname } from "$app/types";
  import { request } from "#lib/api/client.ts";
  import { ApiError } from "#lib/api/errors.ts";
  import { t } from "#lib/i18n/t.ts";
  import { FOLDERS, trailTo, type Crumb } from "./folders.ts";

  // The breadcrumb above a collection's list, and "New folder" (D11).
  let {
    slug,
    label,
    folder,
    href,
    mayCreate,
    found = $bindable(),
    onstart,
    oncreated,
    onmissing,
    onerror,
  }: {
    slug: string;
    /** The collection's plural, as it reads in a sentence. */
    label: string;
    /** The folder being viewed; none is the top level. */
    folder: string | undefined;
    href: (folder: string | undefined) => ResolvedPathname;
    mayCreate: boolean;
    /** The folder whose trail has loaded: until it's `folder`, the list doesn't show it. */
    found?: string;
    /** A write is on its way; old errors go. */
    onstart: () => void;
    oncreated: () => void;
    /** The folder isn't there, or the caller can't read it. */
    onmissing: () => void;
    onerror: (e: unknown) => void;
  } = $props();

  let trail = $state<{ at: string; crumbs: Crumb[]; cut: boolean }>();
  // Only the trail read for this folder shows, never the last one's.
  const shown = $derived(folder && trail?.at === folder ? trail : undefined);
  const crumbs = $derived(shown?.crumbs ?? []);
  let open = $state(false);
  let busy = $state(false);
  let nameError = $state("");
  let nameBox = $state<HTMLInputElement>();
  let newButton = $state<HTMLButtonElement>();

  $effect(() => {
    if (!folder) return;
    const ctl = new AbortController();
    const at = folder;
    trailTo(at, ctl.signal)
      .then((c) => {
        trail = { at, ...c };
        found = at;
      })
      .catch((e) => {
        if (e instanceof ApiError && e.status === 404) onmissing();
        else onerror(e);
      });
    return () => ctl.abort();
  });

  // Focus follows the form in and back out to the button that opened it.
  async function toggle(to: boolean) {
    open = to;
    nameError = "";
    await tick();
    (to ? nameBox : newButton)?.focus();
  }

  async function create(e: SubmitEvent) {
    e.preventDefault();
    const name = String(new FormData(e.currentTarget as HTMLFormElement).get("name") ?? "").trim();
    if (busy) return;
    if (!name) {
      nameError = t("list.folders.nameRequired");
      nameBox?.focus();
      return;
    }
    nameError = "";
    busy = true;
    onstart();
    try {
      // Made for this collection, so it doesn't show in every other one with folders.
      await request("POST", `/api/${FOLDERS}`, { json: { name, folder: folder ?? null, collections: [slug] } });
      void toggle(false);
      oncreated();
    } catch (err) {
      onerror(err);
    } finally {
      busy = false;
    }
  }
</script>

<div class="folders">
  <nav aria-label={t("list.folders.trail")}>
    <ol>
      <li>
        {#if folder}
          <a data-sveltekit-reset="false" href={href(undefined)}>{t("list.folders.all", { label })}</a>
        {:else}
          <span aria-current="page">{t("list.folders.all", { label })}</span>
        {/if}
      </li>
      {#if shown?.cut}
        <!-- A folder above that the caller can't read: there, but not named. -->
        <li><span class="sep" aria-hidden="true">›</span><span>…</span></li>
      {/if}
      {#each crumbs as c, i (c.id)}
        <li>
          <span class="sep" aria-hidden="true">›</span>
          {#if i < crumbs.length - 1}
            <a data-sveltekit-reset="false" href={href(c.id)}>{c.name}</a>
          {:else}
            <span aria-current="page">{c.name}</span>
          {/if}
        </li>
      {/each}
    </ol>
  </nav>
  {#if mayCreate}
    {#if open}
      <form onsubmit={create} novalidate>
        <label class="vh" for="folder-name">{t("list.folders.name")}</label>
        <input
          id="folder-name"
          name="name"
          type="text"
          required
          maxlength="200"
          placeholder={t("list.folders.name")}
          bind:this={nameBox}
          aria-invalid={nameError ? "true" : undefined}
          aria-describedby={nameError ? "folder-name-error" : undefined}
          oninput={() => (nameError = "")}
        />
        <button type="submit" disabled={busy}>{t("list.folders.create")}</button>
        <button type="button" onclick={() => toggle(false)}>{t("session.cancel")}</button>
        {#if nameError}<p id="folder-name-error" class="field-error">{nameError}</p>{/if}
      </form>
    {:else}
      <button type="button" bind:this={newButton} onclick={() => toggle(true)}>{t("list.folders.new")}</button>
    {/if}
  {/if}
</div>

<style>
  .folders {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem 1rem;
    align-items: center;
    justify-content: space-between;
    margin: 0 0 1rem;
  }
  ol {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem 0.5rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: inline-flex;
    gap: 0.5rem;
    align-items: center;
    overflow-wrap: anywhere;
  }
  a {
    display: inline-flex;
    align-items: center;
    min-height: 1.5rem;
  }
  [aria-current="page"] {
    font-weight: 600;
  }
  .sep {
    color: var(--c-muted);
  }
  form {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    min-width: 0;
  }
  form .field-error {
    flex-basis: 100%;
    margin: 0;
  }
  form input {
    width: auto;
    flex: 1 1 12rem;
    min-width: 0;
  }
</style>
