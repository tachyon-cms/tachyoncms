<script lang="ts">
  import "#lib/builder/text.ts";
  import { tick } from "svelte";
  import { t } from "#lib/i18n/t.ts";
  import { pageSizes } from "#lib/list/query.ts";
  import { dataFields } from "#lib/schema/data-fields.ts";
  import { fieldLabel, humanise } from "#lib/schema/labels.ts";
  import type { SchemaEntry } from "#lib/session.svelte.ts";
  import Icon from "#lib/ui/icons/Icon.svelte";
  import type { Draft } from "../draft.svelte.ts";
  import { single, virtualLinks, worldWith } from "../linked.ts";
  import Check from "../options/Check.svelte";
  import { count } from "../options/write.ts";

  type Obj = Record<string, unknown>;

  // List screen (D9): what the list shows and searches, its page sizes, and where the sidebar
  // lists it. A global has no list, so it gets only the sidebar's options.
  let { draft, world, errorsAt }: { draft: Draft; world: SchemaEntry[]; errorsAt: (path: string | null, rule?: string) => string[] } = $props();
  const uid = $props.id();
  const s = $derived(draft.schema);
  const admin = $derived((s.admin ?? {}) as Obj);
  const listed = $derived((s.kind ?? "collection") === "collection");
  const top = $derived(dataFields(s.fields).filter((f) => !!f.name));
  const DOCUMENT: Record<string, () => string> = {
    id: () => t("list.column.id"),
    createdAt: () => t("list.column.createdAt"),
    updatedAt: () => t("list.column.updatedAt"),
    status: () => t("list.column.status"),
  };
  const labelOf = (name: string) => DOCUMENT[name]?.() ?? fieldLabel(top.find((f) => f.name === name) ?? { name: humanise(name) });

  /** Writes `admin[key]`; an `admin` left empty goes, unless it was stored that way. */
  function put(key: string, value: unknown) {
    const a = s.admin as Obj | undefined;
    if (!a) return value !== undefined && draft.set(s, "admin", { [key]: value });
    draft.set(a, key, value);
    if (!Object.keys(a).length && !draft.baseline?.admin) draft.set(s, "admin", undefined);
  }

  // Title field: what `check_admin_names` takes, one short value; a virtual only through a
  // single link. A stored one it doesn't take stays on offer, flagged.
  const links = $derived(virtualLinks(s, worldWith(world, s)).map((l) => `${l.path}.`));
  const titles = $derived(
    top
      .filter((f) =>
        typeof f.virtual === "string"
          ? links.some((l) => (f.virtual as string).startsWith(l)) && single({ ...f, virtual: undefined })
          : ["text", "textarea", "email", "slug", "number", "date", "select"].includes(f.type) && single(f),
      )
      // Two fields of one name are an error the Fields tab shows; offered once here.
      .filter((f, i, all) => all.findIndex((g) => g.name === f.name) === i),
  );
  const title = $derived(typeof admin.useAsTitle === "string" ? admin.useAsTitle : "");

  /** A checklist's names: the stored ones in their order, then the rest, each once. */
  const listOf = (stored: string[], offered: string[]) => [...stored, ...offered].filter((n, i, all) => all.indexOf(n) === i);
  const columns = $derived((Array.isArray(admin.defaultColumns) ? admin.defaultColumns : []) as string[]);
  const columnNames = $derived(listOf(columns, [...top.map((f) => f.name as string), ...Object.keys(DOCUMENT)]));
  const ticked = $derived(columnNames.filter((n) => columns.includes(n)));
  // Searched with `like`, which only a stored text value takes.
  const SEARCHED = ["textarea", "email", "url", "code", "slug"];
  const search = $derived((Array.isArray(admin.listSearchableFields) ? admin.listSearchableFields : []) as string[]);
  const searchNames = $derived(
    listOf(
      search,
      top.filter((f) => typeof f.virtual !== "string" && ((f.type === "text" && f.hasMany !== true) || SEARCHED.includes(f.type))).map((f) => f.name as string),
    ),
  );
  const toggle = (list: string[], name: string, on: boolean) => {
    const next = on ? [...list, name] : list.filter((n) => n !== name);
    return next.length ? next : undefined;
  };

  async function move(name: string, by: number, act: "up" | "down") {
    const next = ticked.slice();
    const i = next.indexOf(name);
    [next[i], next[i + by]] = [next[i + by], next[i]];
    put("defaultColumns", next);
    await tick();
    const at = (a: string) => document.getElementById(`${uid}-${a}-${name}`) as HTMLButtonElement | null;
    const here = at(act);
    (here && !here.disabled ? here : at(act === "up" ? "down" : "up"))?.focus();
  }

  // Page sizes: the list's own defaults when none are stored (`pageSizes`).
  const pagination = $derived((admin.pagination ?? {}) as { defaultLimit?: number; limits?: number[] });
  const sizes = $derived(pageSizes(s));
  const shown = $derived([...sizes.limits, sizes.defaultLimit].filter((n, i, all) => all.indexOf(n) === i));
  function paginate(key: "limits" | "defaultLimit", value: unknown) {
    const next: Obj = { ...pagination, [key]: value };
    if (value === undefined) delete next[key];
    put("pagination", Object.keys(next).length ? next : undefined);
  }
  let offer = $state("");
  const readSizes = (text: string) => {
    const parts = text.split(/[\s,]+/).filter(Boolean);
    const ns = parts.map(count);
    return ns.some((n) => n === null || n === undefined) ? null : parts.length ? (ns as number[]) : undefined;
  };
  const offerText = $derived.by(() => {
    const n = readSizes(offer);
    return offer && (n === null || String(n) === String(pagination.limits)) ? offer : (pagination.limits ?? []).join(", ");
  });
  const badOffer = $derived(readSizes(offerText) === null);
  // D9's "Show [10] per page, offer [10, 20, 50, 100]", either side of each control.
  const sizeWords = $derived(t("builder.settings.pageSizes", { n: "\u0000", sizes: "\u0000" }).split("\u0000"));
  const limitErrors = $derived(errorsAt("admin.pagination.limits"));
  const titleErrors = $derived(errorsAt("admin.useAsTitle"));
  const columnErrors = $derived(errorsAt("admin.defaultColumns"));
  const searchErrors = $derived(errorsAt("admin.listSearchableFields"));
  const defaultErrors = $derived(errorsAt("admin.pagination.defaultLimit"));

  /** A text option, removed when empty; the check says what else is wrong with it. */
  const textOf = (key: string) => (typeof admin[key] === "string" ? (admin[key] as string) : "");
  /** A flag: off removes it, unless it's stored as off. */
  const flag = (key: string, on: boolean) => put(key, on ? true : (draft.baseline?.admin as Obj | undefined)?.[key] === false ? false : undefined);
</script>

{#snippet fault(id: string, messages: string[])}
  {#if messages.length}<p class="field-error" {id}>{messages.join(" ")}</p>{/if}
{/snippet}

{#if listed}
  <label>
    {t("builder.settings.titleField")}
    <select
      id="setting-admin.useAsTitle"
      value={title}
      aria-invalid={titleErrors.length ? "true" : undefined}
      aria-describedby={titleErrors.length ? `${uid}-title` : undefined}
      onchange={(e) => put("useAsTitle", e.currentTarget.value || undefined)}
    >
      <option value="">{t("builder.settings.unset")}</option>
      {#each titles as f (f.name)}<option value={f.name}>{fieldLabel(f)}</option>{/each}
      {#if title && !titles.some((f) => f.name === title)}<option value={title}>{labelOf(title)}</option>{/if}
    </select>
  </label>
  {@render fault(`${uid}-title`, titleErrors)}

  <fieldset class="plain" id="setting-admin.defaultColumns" tabindex="-1" aria-describedby={columnErrors.length ? `${uid}-columns` : undefined}>
    <legend>{t("builder.settings.columns")}</legend>
    <ul class="ticks">
      {#each columnNames as name (name)}
        {@const i = ticked.indexOf(name)}
        <li>
          <Check label={labelOf(name)} value={name} checked={i >= 0} onchange={(on) => put("defaultColumns", toggle(columns, name, on))} />
          {#if i >= 0}
            <button type="button" class="icon" id="{uid}-up-{name}" disabled={i === 0} aria-label={t("rows.moveUp", { row: labelOf(name) })} onclick={() => move(name, -1, "up")}
              ><Icon name="up" /></button
            >
            <button
              type="button"
              class="icon"
              id="{uid}-down-{name}"
              disabled={i === ticked.length - 1}
              aria-label={t("rows.moveDown", { row: labelOf(name) })}
              onclick={() => move(name, 1, "down")}><Icon name="down" /></button
            >
          {/if}
        </li>
      {/each}
    </ul>
  </fieldset>
  {@render fault(`${uid}-columns`, columnErrors)}

  <fieldset class="plain" id="setting-admin.listSearchableFields" tabindex="-1" aria-describedby={searchErrors.length ? `${uid}-search` : undefined}>
    <legend>{t("builder.settings.searchIn")}</legend>
    <ul class="ticks">
      {#each searchNames as name (name)}
        <li><Check label={labelOf(name)} value={name} checked={search.includes(name)} onchange={(on) => put("listSearchableFields", toggle(search, name, on))} /></li>
      {/each}
    </ul>
  </fieldset>
  {@render fault(`${uid}-search`, searchErrors)}

  <div class="sentence">
    <label for="setting-admin.pagination.defaultLimit">{sizeWords[0].trim()}</label>
    <select
      id="setting-admin.pagination.defaultLimit"
      value={String(sizes.defaultLimit)}
      aria-invalid={defaultErrors.length ? "true" : undefined}
      aria-describedby={defaultErrors.length ? `${uid}-pages` : undefined}
      onchange={(e) => {
        const n = Number(e.currentTarget.value);
        const fallback = pageSizes({ ...s, admin: { pagination: { limits: pagination.limits } } }).defaultLimit;
        const stored = (draft.baseline?.admin?.pagination as { defaultLimit?: number } | undefined)?.defaultLimit;
        paginate("defaultLimit", n === fallback && stored !== n ? undefined : n);
      }}
    >
      {#each shown as n (n)}<option value={String(n)}>{n}</option>{/each}
    </select>
    <label for="setting-admin.pagination.limits">{sizeWords[1].trim()}</label>
    <input
      id="setting-admin.pagination.limits"
      type="text"
      size="12"
      inputmode="numeric"
      value={offerText}
      aria-invalid={badOffer || limitErrors.length ? "true" : undefined}
      aria-describedby={badOffer || limitErrors.length ? `${uid}-pages` : undefined}
      oninput={(e) => {
        offer = e.currentTarget.value;
        const n = readSizes(offer);
        if (n !== null) paginate("limits", n);
      }}
    />
  </div>
  {@render fault(
    `${uid}-pages`,
    badOffer ? [t("check.integer")] : [...defaultErrors, ...limitErrors],
  )}
{/if}

{#snippet text(key: string, label: string)}
  {@const errors = errorsAt(`admin.${key}`)}
  <label>
    {label}
    <input
      id="setting-admin.{key}"
      type="text"
      value={textOf(key)}
      aria-invalid={errors.length ? "true" : undefined}
      aria-describedby={errors.length ? `${uid}-${key}` : undefined}
      oninput={(e) => put(key, e.currentTarget.value || undefined)}
    />
  </label>
  {@render fault(`${uid}-${key}`, errors)}
{/snippet}
{@render text("group", t("builder.settings.sidebarHeading"))}
{@render text("description", t("builder.settings.description"))}
<Check id="setting-admin.hidden" label={t("builder.settings.hideSidebar")} checked={admin.hidden === true} onchange={(on) => flag("hidden", on)} />
<Check id="setting-admin.hideAPIURL" label={t("builder.settings.hideApi")} checked={admin.hideAPIURL === true} onchange={(on) => flag("hideAPIURL", on)} />
