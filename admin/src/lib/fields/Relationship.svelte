<script lang="ts">
  import { tick } from "svelte";
  import { request } from "#lib/api/client.ts";
  import { defaultsToCaller } from "#lib/form/values.ts";
  import { t } from "#lib/i18n/t.ts";
  import { docHref } from "#lib/nav.ts";
  import { fieldLabel, labelOf } from "#lib/schema/labels.ts";
  import { titleOf } from "#lib/schema/title.ts";
  import { can, errorText } from "#lib/session.svelte.ts";
  import Combobox, { type Option } from "#lib/ui/Combobox.svelte";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import LibraryDialog from "#lib/media/LibraryDialog.svelte";
  import { uploadOf } from "#lib/media/upload.ts";
  import Field from "./Field.svelte";
  import { formContext, type FieldProps } from "./props.ts";
  import { type Link, linkedFromOf, linksOf, linkTitle, schemaOf, searchable, searchableTitle, searchQuery, targetsOf, valueOf } from "./relationship.ts";

  // A link to other documents (D14a): the chosen ones, each opening its edit screen, and a
  // combobox that searches the target by its title. Several targets: a collection first.
  // `hasMany`: an ordered list, moved by buttons or by its handle, up to `maxRows`.
  // An upload field is one to an upload collection, with thumbnails and the library.
  let { field, path, value = $bindable(), readOnly, errors, compact }: FieldProps = $props();
  const form = formContext();
  const label = $derived(fieldLabel(field));
  const chosen = $derived(linksOf(field, value));
  const many = $derived(!!field.hasMany);
  const poly = $derived(Array.isArray(field.relationTo));
  const targets = $derived(targetsOf(field));
  // What the caller may search. The server already leaves out of the schema each target they
  // can't read (`shown_schema`); users they may read but not list (F-I5).
  const offered = $derived(targets.filter(searchable));
  let from = $state("");
  const target = $derived(offered.includes(from) ? from : (offered[0] ?? ""));
  const names = (slug: string) => labelOf(schemaOf(slug, form.schemas) ?? { slug });
  // A `$user.id` field is the server's to fill on create (F-C3).
  const creating = $derived(form.mode === "create" && defaultsToCaller(field));
  // Nothing to search: read-only, or only users and they can't list them.
  const display = $derived(readOnly || creating || !offered.length);
  // Profiles have no edit screen of their own to link to yet, so users are text, as any
  // read-only field; so is a `$user.id` field before the server fills it.
  const asText = $derived(creating || (display && targets.every((s) => s === "users")));
  const max = $derived(field.maxRows as number | undefined);
  const full = $derived(many && max != null && chosen.length >= max);
  const note = $derived(
    full
      ? t("rows.atMost", { count: max ?? 0 })
      : target && !searchableTitle(target, form.schemas)
        ? t("relationship.newest", { label: names(target).plural })
        : undefined,
  );
  const title = (l: Link) => linkTitle(form.links, l);
  const isUpload = $derived(field.type === "upload");
  // `displayPreview`: the field's own, else its collection's.
  const thumb = (l: Link) => {
    const show = (field.displayPreview as boolean | undefined) ?? uploadOf(schemaOf(l.relationTo, form.schemas) ?? { slug: "", fields: [] })?.displayPreview;
    return isUpload && show ? form.links.get(`${l.relationTo}:${l.id}`)?.thumbnail : undefined;
  };
  // Thumbnails of what the search found, kept for the one picked; never drawn, so not reactive.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity
  const thumbs = new Map<string, string>();
  // The Library button while the dialog is open, for focus to go back to.
  let library = $state<HTMLElement>();

  // Each link's key, beside the list as Rows keeps them, so focus and drag follow a link that moves.
  const keys: number[] = [];
  let next = 0;
  const keyed = $derived.by(() => {
    keys.length = Math.min(keys.length, chosen.length);
    return chosen.map((_, i) => (keys[i] ??= next++));
  });
  let list = $state<HTMLElement>();
  let root = $state<HTMLElement>();
  let said = $state("");

  function write(links: Link[], order: number[]) {
    keys.splice(0, keys.length, ...order);
    value = valueOf(field, links);
  }

  async function say(text: string) {
    said = "";
    await tick();
    said = text;
  }

  /** Focuses `act` on the link keyed `key`, else `or`, else the search box. */
  async function focus(key: number | undefined, act: string, or?: string) {
    await tick();
    const item = key == null ? null : list?.querySelector(`[data-key="${key}"]`);
    const pick = (a?: string) => (a ? item?.querySelector<HTMLElement>(`[data-act="${a}"]:not(:disabled)`) : null);
    (pick(act) ?? pick(or) ?? root?.querySelector<HTMLElement>('[role="combobox"]:not(select)'))?.focus();
  }

  function move(i: number, to: number, act?: "up" | "down") {
    if (to < 0 || to >= chosen.length || to === i) return;
    const [links, order] = [[...chosen], [...keyed]];
    links.splice(to, 0, ...links.splice(i, 1));
    order.splice(to, 0, ...order.splice(i, 1));
    write(links, order);
    void say(t("rows.moved", { row: title(links[to]), position: to + 1, count: links.length }));
    if (act) void focus(order[to], act, act === "up" ? "down" : "up");
  }

  function remove(i: number) {
    const [links, order] = [[...chosen], [...keyed]];
    const [gone] = links.splice(i, 1);
    order.splice(i, 1);
    write(links, order);
    if (many) void say(t("rows.removed", { row: title(gone) }));
    void focus(order[Math.min(i, order.length - 1)], "remove");
  }

  function pick(o: Option) {
    if (full) return;
    const link = { relationTo: target, id: o.value };
    const thumbnail = thumbs.get(o.value);
    form.links.set(`${target}:${o.value}`, thumbnail ? { title: o.label, thumbnail } : { title: o.label });
    if (many) write([...chosen, link], [...keyed, next++]);
    else write([link], [next++]);
  }

  /** What the search and the library send so the server offers only what the save will take. */
  const linkedFrom = () => (form.doc ? linkedFromOf(field, path, form.source, form.fields, form.doc(), form.schemas) : undefined);

  async function find(q: string): Promise<Option[]> {
    const slug = target;
    let found: { docs: ({ id: string } & Record<string, unknown>)[] };
    try {
      const query = searchQuery(field, slug, q, form.schemas, linkedFrom());
      found = await request("GET", slug === "users" ? "/api/users" : `/api/${encodeURIComponent(slug)}`, { query });
    } catch (e) {
      throw new Error(errorText(e).text, { cause: e });
    }
    for (const d of found.docs) if (typeof d.thumbnailURL === "string") thumbs.set(d.id, d.thumbnailURL);
    return found.docs.filter((d) => !chosen.some((l) => l.relationTo === slug && l.id === d.id)).map((d) => ({ value: d.id, label: docTitle(slug, d) }));
  }

  /** How a document of `slug` is named, wherever it was found: a profile by its name, else by its title. */
  function docTitle(slug: string, d: { id: string } & Record<string, unknown>): string {
    const schema = schemaOf(slug, form.schemas);
    return slug === "users" ? (typeof d.name === "string" && d.name.trim() ? d.name : t("fields.aUser")) : schema ? titleOf(schema, d) : d.id;
  }

  // Dragging by the handle: `to` is where the link would land, as the buttons count.
  let drag = $state<{ from: number; to: number } | null>(null);
  function grab(e: PointerEvent, i: number) {
    if (e.button !== 0) return;
    e.preventDefault();
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    drag = { from: i, to: i };
  }
  function pull(e: PointerEvent) {
    if (!drag || !list) return;
    const { from: at } = drag;
    drag.to = [...list.querySelectorAll<HTMLElement>(":scope > li")].filter((li, j) => {
      const r = li.getBoundingClientRect();
      return j !== at && r.top + r.height / 2 < e.clientY;
    }).length;
  }
  function drop() {
    if (!drag) return;
    const { from: at, to } = drag;
    drag = null;
    move(at, to);
  }
  const line = (i: number) => (!drag || drag.to === drag.from || i !== drag.to ? null : drag.to < drag.from ? "before" : "after");
</script>

{#snippet named(l: Link)}
  {@const src = thumb(l)}
  {#if src}<img class="thumb" {src} alt="" />{/if}
  {#if form.links.has(`${l.relationTo}:${l.id}`)}
    <a href={docHref(l.relationTo, l.id)}>{title(l)}</a>
  {:else}
    <span class="muted">{title(l)}</span>
  {/if}
  {#if poly}<span class="kind">{names(l.relationTo).singular}</span>{/if}
{/snippet}

{#if asText}
  <Field {field} {errors} readOnly {compact}>
    {#snippet children(a)}
      <input {...a} type="text" readonly value={creating ? t("fields.userDefault") : chosen.map(title).join(", ")} />
    {/snippet}
  </Field>
{:else if display}
  <Field {field} {errors} readOnly {compact} layout="fieldset">
    {#if chosen.length}
      <ol aria-label={t("relationship.chosen", { label })}>
        {#each chosen as l, i (i)}
          <li><span class="name">{@render named(l)}</span></li>
        {/each}
      </ol>
    {:else}
      <p class="none">{t("fields.select.none")}</p>
    {/if}
  </Field>
{:else}
  <Field {field} {errors} {readOnly} {compact} {note}>
    {#snippet children(a)}
      <div class="rel" bind:this={root}>
        {#if chosen.length}
          <ol aria-label={t("relationship.chosen", { label })} bind:this={list}>
            {#each chosen as l, i (keyed[i])}
              {@const name = title(l)}
              <li data-key={keyed[i]} data-line={line(i)} class:dragging={drag?.from === i}>
                {#if many}
                  <span class="handle" aria-hidden="true" onpointerdown={(e) => grab(e, i)} onpointermove={pull} onpointerup={drop} onpointercancel={() => (drag = null)}
                    ><Icon name="grip" /></span
                  >
                {/if}
                <span class="name">{@render named(l)}</span>
                <span class="acts">
                  {#if many}
                    <button type="button" data-act="up" aria-label={t("rows.moveUp", { row: name })} disabled={i === 0} onclick={() => move(i, i - 1, "up")}
                      ><Icon name="up" /></button
                    >
                    <button type="button" data-act="down" aria-label={t("rows.moveDown", { row: name })} disabled={i === chosen.length - 1} onclick={() => move(i, i + 1, "down")}
                      ><Icon name="down" /></button
                    >
                  {/if}
                  <button type="button" data-act="remove" class="remove" aria-label={t("fields.remove", { label: name })} onclick={() => remove(i)}
                    ><Icon name="close" /></button
                  >
                </span>
              </li>
            {/each}
          </ol>
        {/if}
        <div class="find">
          {#if poly}
            <select aria-label={t("relationship.searchIn")} value={target} onchange={(e) => (from = e.currentTarget.value)}>
              {#each offered as slug (slug)}<option value={slug}>{names(slug).plural}</option>{/each}
            </select>
          {/if}
          <!-- Keyed by collection, so a search started in one never fills another's list. -->
          {#key target}
            <Combobox
              {...a}
              aria-readonly={full ? "true" : a["aria-readonly"]}
              readOnly={full}
              placeholder={t("list.search", { label: names(target).plural })}
              multiple
              delay={250}
              search={find}
              onpick={pick}
            />
          {/key}
          {#if isUpload && !full}
            <button type="button" class="library" onclick={(e) => (library = e.currentTarget)}>{t("media.library")}</button>
          {/if}
        </div>
        {#if library}
          <LibraryDialog
            schema={schemaOf(target, form.schemas) ?? { slug: target, fields: [] }}
            {field}
            from={linkedFrom()}
            chosen={chosen.filter((l) => l.relationTo === target).map((l) => l.id)}
            {many}
            opener={library}
            onpick={(d) => {
              thumbs.set(d.id, typeof d.thumbnailURL === "string" ? d.thumbnailURL : "");
              pick({ value: d.id, label: docTitle(target, d) });
              if (full) library = undefined;
            }}
            onclose={() => (library = undefined)}
          />
        {/if}
        <!-- A filter picks what exists; making one belongs to the edit screen. -->
        {#if !compact && !full && target !== "users" && form.sample}
          <!-- Nothing is made from a sample form: the button says why it's off, whoever may
               create there, since the writer may. -->
          <p class="off">
            <button type="button" disabled aria-describedby="{a.id}-off"><Icon name="plus" />{t("relationship.addNew", { label: names(target).singular })}</button>
            <span id="{a.id}-off">{form.sample.writesOff}</span>
          </p>
        {:else if !compact && !full && target !== "users" && can(target, "create")}
          <a class="add" href={docHref(target, "new")} target="_blank" rel="noopener noreferrer"
            ><Icon name="plus" />{t("relationship.addNew", { label: names(target).singular })}<span class="vh">{t("fields.newTab")}</span></a
          >
        {/if}
        {#if many}<p class="vh" role="status">{said}</p>{/if}
      </div>
    {/snippet}
  </Field>
{/if}

<style>
  .rel {
    flex: 1;
    min-width: 0;
  }
  ol {
    margin: 0 0 0.5rem;
    padding: 0;
    list-style: none;
    border: 1px solid var(--c-line);
    border-radius: 6px;
    background: var(--c-surface);
  }
  li {
    position: relative;
    display: flex;
    align-items: center;
    gap: 0.25rem;
    min-height: 2.5rem;
    padding: 0 0.25rem 0 0.625rem;
  }
  li + li {
    border-top: 1px solid var(--c-line);
  }
  li.dragging {
    opacity: 0.55;
  }
  li[data-line]::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    height: 3px;
    border-radius: 2px;
    background: var(--c-accent);
  }
  li[data-line="before"]::after {
    top: -2px;
  }
  li[data-line="after"]::after {
    bottom: -2px;
  }
  .handle {
    display: grid;
    place-items: center;
    width: 1.5rem;
    min-height: 2rem;
    margin-left: -0.375rem;
    color: var(--c-muted);
    cursor: grab;
    touch-action: none;
  }
  .handle :global(svg) {
    stroke-width: 3;
  }
  .thumb {
    flex: none;
    width: 2rem;
    height: 2rem;
    margin-right: 0.375rem;
    border-radius: 4px;
    border: 1px solid var(--c-line);
    object-fit: cover;
    vertical-align: middle;
  }
  .library {
    flex: none;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .name a {
    font-weight: 600;
  }
  .none {
    margin: 0;
    color: var(--c-muted);
  }
  .muted,
  .kind {
    color: var(--c-muted);
  }
  .kind {
    margin-left: 0.5rem;
    font-size: 0.8125rem;
  }
  .acts {
    display: flex;
    flex: none;
  }
  .acts button {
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
  .acts button:hover:not(:disabled) {
    background: var(--c-bg);
    color: var(--c-text);
  }
  .acts .remove:hover {
    color: var(--c-danger);
  }
  .acts button:disabled {
    cursor: not-allowed;
    opacity: 0.4;
  }
  .find {
    display: flex;
    gap: 0.5rem;
  }
  .find select {
    flex: none;
    width: auto;
    max-width: 40%;
  }
  .add {
    display: inline-flex;
    align-items: center;
    gap: 0.25rem;
    min-height: 1.5rem;
    margin-top: 0.375rem;
    font-size: 0.875rem;
  }
  @media (width < 600px) {
    .find {
      flex-direction: column;
    }
    .find select {
      max-width: none;
    }
  }
</style>
